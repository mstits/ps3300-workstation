//! Compare the synth tracks of two takes this window started and stopped.
//! Saving a local HTML page is explicit. It links the original files and never
//! starts playback. Closing the review, leaving Stage, PANIC, another recording
//! or an unmuted Call cancels a pending launch. A requested save can still finish.
//! An already opened browser tab is independent of Stage, PANIC and Call.
//! Labels and an explicit choice for the next take are local to this
//! window. A failed recording or a mode change does not use that choice.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Ui};
use rustix::fs::{Mode, OFlags, open, openat};

use super::take::{Take, inspect};
use crate::widgets::{SILKSCREEN, SILK_SOFT, VFD_CYAN, WARN_ORANGE};

const RECENT: usize = 8;
const LABELS: [&str; 4] = ["Synth input", "Chirp", "Bright", "Low"];
const HEAD: &str = include_str!("../../../../../assets/listening/head.html");
const FOOT: &str = include_str!("../../../../../assets/listening/foot.html");

#[derive(Clone)]
struct Clip {
    take: Take,
    label: &'static str,
    gesture: Option<&'static str>,
    start: f64,
}

struct Pending {
    panic: u64,
    saved: Receiver<Result<PathBuf, Problem>>,
}

#[derive(Debug)]
struct Problem {
    reason: String,
    // The one side rechecked successfully when its partner failed.
    good_side: Option<usize>,
}

impl From<&str> for Problem {
    fn from(reason: &str) -> Self {
        Self { reason: reason.into(), good_side: None }
    }
}

#[derive(Default)]
pub(super) struct Comparison {
    pub(super) root: Option<PathBuf>,
    pub(super) open: bool,
    recent: Vec<Clip>,
    pick: [usize; 2],
    skipped: Option<String>,
    message: Option<Result<String, Problem>>,
    pending: Option<Pending>,
    next_with: Option<String>,
}

impl Comparison {
    #[cfg(test)]
    pub(super) fn names(&self) -> Vec<String> {
        self.recent.iter().map(|c| c.take.name.clone()).collect()
    }

    #[cfg(test)]
    pub(super) fn examples(&mut self) {
        use super::take::example;
        self.finished(Ok(example("2026-12-27-113010", 10.5, None)));
        self.finished(Ok(example("2026-12-27-113100", 11.2, Some("Check timing · input trouble".into()))));
        for (i, (label, start)) in [(LABELS[2], 1.5), (LABELS[3], 2.0)].into_iter().enumerate() {
            let c = &mut self.recent[self.pick[i]];
            c.label = label;
            c.gesture = Some(["Chord size", "Speed"][i]);
            c.start = start;
        }
    }

    pub(super) fn new(root: Option<PathBuf>) -> Self {
        Self { root, ..Self::default() }
    }

    pub(super) fn finished(&mut self, checked: Result<Take, String>) {
        self.pending = None;
        self.message = None;
        let take = match checked {
            Err(why) => {
                tracing::warn!("Recording excluded from keyboard comparison: {why}");
                self.skipped = Some(format!("Latest take excluded. {why}"));
                return;
            }
            Ok(take) => take,
        };
        self.skipped = None;
        self.recent.retain(|c| c.take.name != take.name);
        self.recent.insert(0, Clip { take, label: LABELS[0], gesture: None, start: 0.0 });
        // Match the original folder, never a row index left over from
        // before Stop. A new take under a reused name starts unlabelled.
        let keep = self.next_with.take();
        if self.recent.len() > RECENT {
            // If the player picked the oldest take, retire the next
            // oldest from the list instead. All files stay on disk.
            let oldest = &self.recent[RECENT].take.name;
            self.recent.remove(if keep.as_ref() == Some(oldest) { RECENT - 1 } else { RECENT });
        }
        let a = self.recent.iter().enumerate().skip(1)
            .find(|(_, c)| Some(&c.take.name) == keep.as_ref())
            .map_or(usize::from(self.recent.len() > 1), |(i, _)| i);
        self.pick = [a, 0];
    }

    pub(super) fn show(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.pending = None;
            self.message = None;
        }
    }

    fn row(&mut self, ui: &mut Ui, i: usize, side: &str) {
        let single = self.recent.len() == 1;
        let before = self.pick[i];
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(side).size(18.0).color(VFD_CYAN));
            if single {
                ui.label("Character");
            } else {
                egui::ComboBox::from_id_salt("folder").width(163.0)
                    .selected_text(&self.recent[self.pick[i]].take.name).show_ui(ui, |ui| {
                        for (n, clip) in self.recent.iter().enumerate() {
                            ui.selectable_value(&mut self.pick[i], n, &clip.take.name);
                        }
                    }).response.accessible_name(format!("Recording {side}"));
            }
            let c = &mut self.recent[self.pick[i]];
            let prior = (c.label, c.gesture, c.start);
            egui::ComboBox::from_id_salt("label").width(118.0).selected_text(c.label).show_ui(ui, |ui| {
                for label in LABELS {
                    ui.selectable_value(&mut c.label, label, label);
                }
            }).response.accessible_name(format!("Character {side}"));
            egui::ComboBox::from_id_salt("gesture").width(112.0).selected_text(c.gesture.unwrap_or("Gesture…")).show_ui(ui, |ui| {
                ui.selectable_value(&mut c.gesture, None, "No label");
                for gesture in ["Speed", "Chord size"] {
                    ui.selectable_value(&mut c.gesture, Some(gesture), gesture);
                }
            }).response.accessible_name(format!("Gesture {side}"));
            ui.label("Start");
            ui.add(egui::DragValue::new(&mut c.start).range(0.0..=c.take.seconds).speed(0.01).fixed_decimals(2).suffix(" s"))
                .accessible_name(format!("Start {side} in seconds"));
            ui.colored_label(SILK_SOFT, format!("of {:.2} s", c.take.seconds));
            if before != self.pick[i] || prior != (c.label, c.gesture, c.start) {
                self.message = None;
            }
        });
        if !single && let Some(warning) = &self.recent[self.pick[i]].take.warning {
            ui.colored_label(WARN_ORANGE, format!("{side}   {warning}"));
        }
    }

    fn controls(&mut self, ui: &mut Ui, blocked: Option<&str>) -> bool {
        ui.set_width(626.0);
        if let Some(why) = &self.skipped {
            ui.colored_label(WARN_ORANGE, why);
        }
        if self.recent.len() == 1 {
            let clip = &self.recent[0];
            if let Some(warning) = &clip.take.warning {
                ui.heading(format!("Review your first take · {}", clip.take.name));
                ui.colored_label(WARN_ORANGE, warning);
                ui.label("Listen to synth.wav for gaps or a cut-off ending before recording the next take.");
            } else {
                ui.heading(format!("Label your first take · {}", clip.take.name));
            }
            ui.colored_label(SILK_SOFT, "Choose the character and gesture you played, or leave Synth input. Set Start to the first key.");
            ui.separator();
            ui.push_id(0_usize, |ui| self.row(ui, 0, "A"));
            ui.separator();
            ui.colored_label(VFD_CYAN, "Next   ·   Press Done, record the same phrase again, then return to Compare takes.");
            ui.label("Labels stay with your recent takes in this window. They do not change the sound.");
            return false;
        }
        if self.recent.is_empty() {
            ui.heading("Record the same phrase twice");
            ui.label("Press RECORD, wait for the red light, play, then press RECORD again to stop. Use the same keys for both takes.");
            ui.label("For Chirp, try Bright first and Low second. Keep MIC TRACK off.");
            ui.colored_label(SILK_SOFT, "Only Record takes started and stopped in this window since launch appear here. Keep 60 s and loops stay separate.");
            return false;
        }
        ui.label(egui::RichText::new("Line up the first key in each take").size(17.0).color(SILKSCREEN));
        ui.colored_label(SILK_SOFT, "Choose two recordings, newest first in each list. Character and gesture are your labels.");
        ui.separator();
        for (i, side) in ["A", "B"].into_iter().enumerate() {
            ui.push_id(i, |ui| self.row(ui, i, side));
        }
        ui.separator();
        let length = match duration(self.pick.map(|i| &self.recent[i])) {
            Ok(n) => n,
            Err(why) => {
                ui.colored_label(WARN_ORANGE, why);
                return false;
            }
        };
        if length >= 8.0 {
            ui.colored_label(VFD_CYAN, "8 seconds    /    Opening     ·     Chord     ·     Return");
        } else {
            ui.label(format!("Compare {length:.2} s. Leave 8 seconds after both starts for the three chord shortcuts."));
        }
        ui.colored_label(SILK_SOFT, "The page links only synth.wav and stays beside your session folders. Check the input and use headphones. Press Play in your browser to listen.");
        if let Some(why) = blocked {
            ui.colored_label(WARN_ORANGE, why);
        }
        blocked.is_none()
    }

    pub(super) fn window(&mut self, ctx: &egui::Context, blocked: Option<&str>, rt: Option<&tokio::runtime::Runtime>, panic: u64) {
        let mut open = true;
        let mut done = false;
        let mut save = false;
        let busy = self.pending.is_some();
        egui::Window::new("Compare keyboard takes")
            .order(crate::app::VIEW_ORDER).open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false).resizable(false)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.spacing_mut().interact_size.y = 25.0;
                ui.visuals_mut().override_text_color = Some(SILKSCREEN);
                let ready = ui.add_enabled_ui(!busy, |ui| self.controls(ui, blocked)).inner;
                if let Some(result) = &self.message {
                    match result {
                        Ok(s) => { ui.colored_label(VFD_CYAN, s); }
                        Err(e) => {
                            ui.colored_label(WARN_ORANGE, &e.reason);
                            if let Some(i) = e.good_side {
                                let side = ["A", "B"][i];
                                let name = &self.recent[self.pick[i]].take.name;
                                if self.next_with.as_ref() != Some(name) && ui.button(format!("Pair next recording with {side}")).clicked() {
                                    self.next_with = Some(name.clone());
                                }
                            }
                        }
                    }
                }
                if let Some(name) = &self.next_with && ui.horizontal(|ui| {
                    ui.colored_label(VFD_CYAN, format!("Next recording pairs with {name}. Press Done to record."));
                    ui.button("Cancel pairing").clicked()
                }).inner {
                    self.next_with = None;
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if self.recent.len() >= 2 {
                        let label = egui::RichText::new("Save and open local player").color(egui::Color32::BLACK);
                        save = ui.add_enabled(ready && !busy, egui::Button::new(label).fill(SILKSCREEN)).clicked();
                    }
                    if busy { ui.spinner(); }
                    done = ui.button("Done").clicked();
                });
            });
        if !open || done {
            self.show(false);
            return;
        }
        if save {
            let Some((rt, root)) = rt.zip(self.root.clone()) else {
                tracing::warn!("Keyboard comparison stopped: no local recorder is available");
                self.message = Some(Err("No local recorder is available.".into()));
                return;
            };
            let pair = self.pick.map(|i| self.recent[i].clone());
            let (tx, saved) = mpsc::channel();
            rt.spawn_blocking(move || {
                let _ = tx.send(save_pair(&root, [&pair[0], &pair[1]]));
            });
            self.message = None;
            self.pending = Some(Pending { panic, saved });
        }
        self.poll(panic, blocked.is_some(), super::show_folder);
    }

    fn poll(&mut self, panic: u64, blocked: bool, launch: impl FnOnce(&Path) -> Result<(), String>) {
        let Some(job) = &self.pending else { return };
        let result = if blocked || job.panic != panic {
            Err("Player launch cancelled. Check the session folder for the saved page.".into())
        } else {
            match job.saved.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(_) => Err("The comparison could not finish.".into()),
                Ok(saved) => saved.and_then(|path| {
                    let name = super::take_name(&path);
                    launch(&path).map_err(|_| Problem { reason: format!("Open {name} in your browser from the sessions folder."), good_side: None })?;
                    Ok(format!("Saved {name}. Stop playback in the browser."))
                }),
            }
        };
        self.pending = None;
        if let Err(e) = &result {
            tracing::warn!("Keyboard comparison stopped: {}", e.reason);
        }
        self.message = Some(result);
    }
}

fn duration([a, b]: [&Clip; 2]) -> Result<f64, &'static str> {
    if a.take.name == b.take.name {
        return Err("Choose two different recordings.");
    }
    let mut seconds = 8.0_f64;
    for c in [a, b] {
        if !c.start.is_finite() || c.start < 0.0 || c.take.seconds - c.start < 0.01 {
            return Err("Move the start earlier so both takes have audio left.");
        }
        seconds = seconds.min(c.take.seconds - c.start);
    }
    Ok(seconds)
}

fn page(pair: [&Clip; 2], seconds: f64) -> String {
    let mut html = String::from(HEAD);
    html.push_str(r#"<div class="keys-heading"><h2>Keyboard takes</h2><button type="button" data-stop>Stop</button></div>
<p>Use headphones. Only the synth input is linked. Check the session names against your notes before comparing.</p>"#);
    if seconds >= 8.0 {
        html.push_str("<p>In the chord exercise, listen for C6 alone, all three keys, then C6 again. Times run from each start.</p>");
    }
    html.push_str(r#"<section class="keyboard">"#);
    for (side, c) in ["A", "B"].into_iter().zip(pair) {
        // Only the recorder timestamp and fixed menu choices reach the markup.
        let (name, label, start) = (&c.take.name, c.label, c.start);
        let label = c.gesture.map_or_else(|| label.to_owned(), |gesture| format!("{label} · {gesture}"));
        html += &format!(r#"<article class="take"><div><div class="legend">Take {side}</div><h3>{label}</h3><small>{name}</small>"#);
        if let Some(warning) = &c.take.warning {
            // inspect constructs this line only from counts and fixed phrases.
            html += &format!(r#"<small class="warning">{warning}</small>"#);
        }
        html += &format!(r#"</div><button type="button" data-start="{start}" data-seconds="{seconds}" aria-label="{side} {label} excerpt">Play {seconds:.2} s from {start:.2} s</button>"#);
        if seconds >= 8.0 {
            html.push_str(r#"<div class="parts">"#);
            for offset in [0, 3, 6] {
                let cue = start + f64::from(offset);
                let text = format!("{offset} to {} s", offset + 2);
                html += &format!(r#"<button type="button" data-part data-start="{cue}" data-seconds="2" aria-label="{side} {label} {text}">{text}</button>"#);
            }
            html.push_str("</div>");
        }
        html += &format!(r#"<div><small role="status"></small><audio controls preload="none" aria-label="{side} {label}" src="./{name}/synth.wav"></audio></div></article>"#);
    }
    html + "</section>" + FOOT
}

fn save_pair(root: &Path, pair: [&Clip; 2]) -> Result<PathBuf, Problem> {
    let seconds = duration(pair)?;
    let mut errors = Vec::new();
    let mut good_side = None;
    for (i, c) in pair.iter().enumerate() {
        let name = &c.take.name;
        let why = match inspect(root, &root.join(name)) {
            Ok(take) if take == c.take => {
                good_side = Some(i);
                continue;
            }
            Ok(_) => "A selected file has changed since Stop. Choose another recording.".into(),
            Err(why) => why,
        };
        errors.push(format!("{} · {name}   {why}", ["A", "B"][i]));
    }
    if !errors.is_empty() {
        return Err(Problem { reason: errors.join("\n"), good_side });
    }
    let name = format!("listen-{}.html", super::time_name());
    let flags = OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = open(root, OFlags::RDONLY | OFlags::DIRECTORY | flags, Mode::empty()).map_err(|_| "Could not open the sessions folder.")?;
    let fd = openat(dir, name.as_str(), OFlags::CREATE | OFlags::WRONLY | OFlags::EXCL | flags, Mode::RUSR | Mode::WUSR)
        .map_err(|_| "Could not create a new listening page. Check the folder or try again in a second.")?;
    let mut file = File::from(fd);
    file.write_all(page(pair, seconds).as_bytes()).and_then(|_| file.sync_all()).map_err(|_| "Could not finish saving the listening page.")?;
    Ok(root.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use ps3300_audio::wav;
    use serde_json::json;

    #[test]
    fn first_take_warns_before_recording_another_and_stays_available_as_a() {
        use super::super::take::example;
        use egui_kittest::{Harness, kittest::Queryable};

        let warning = "Check timing · 17 lost samples · input gap · stream error · recording limit reached";
        for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
            let mut desk = Comparison::default();
            desk.finished(Ok(example("2026-12-27-113010", 10.5, Some(warning.into()))));
            let mut h = Harness::builder().with_size(size).build_ui_state(|ui, desk| desk.window(ui.ctx(), None, None, 0), desk);
            h.run_steps(3);
            let review = h.get_by_label("Compare keyboard takes").rect();
            assert!(review.contains_rect(h.get_by_label(warning).rect()), "{size:?}");
            h.get_by_label("Review your first take · 2026-12-27-113010");
            assert!(h.query_by_label("One take ready. Record a second.").is_none());
            h.state_mut().finished(Ok(example("2026-12-27-113100", 11.2, None)));
            h.run_steps(3);
            h.get_by_label(&format!("A   {warning}"));
            h.get_by_label("Save and open local player").click();
            h.run_steps(3);
            h.get_by_label("No local recorder is available.");
        }
    }

    #[test]
    fn the_two_starts_are_independent_and_the_shorter_take_limits_both() {
        let mut desk = Comparison::default();
        desk.examples();
        let [a, b] = desk.pick.map(|i| &desk.recent[i]);
        assert_eq!(duration([a, b]), Ok(8.0));
        assert!(duration([a, a]).is_err());
        for start in [-0.01, f64::NAN, b.take.seconds] {
            assert!(duration([a, &Clip { start, ..b.clone() }]).is_err());
        }
        let short = Clip { start: b.take.seconds - 1.0, ..b.clone() };
        assert_eq!(duration([a, &short]), Ok(1.0));
        let html = page([a, &short], 1.0);
        assert!(!html.contains("data-part data-start"));
        assert_eq!(html.matches("data-seconds=\"1\"").count(), 2);
        assert!(html.contains("Check timing"));
        assert!(html.contains("input trouble"));
    }

    #[test]
    fn launch_once_unless_stopped_blocked_or_closed_before_the_reply() {
        for event in ["open", "panic", "record", "close"] {
            let mut desk = Comparison::default();
            desk.show(true);
            let (tx, saved) = mpsc::channel();
            desk.pending = Some(Pending { panic: 7, saved });
            desk.poll(7, false, |_| panic!("not ready"));
            tx.send(Ok("listen-test.html".into())).unwrap();
            if event == "close" {
                desk.show(false);
                desk.show(true);
            }
            let mut opens = 0;
            desk.poll(if event == "panic" { 8 } else { 7 }, event == "record", |_| { opens += 1; Ok(()) });
            desk.poll(7, false, |_| panic!("stale reply"));
            assert_eq!(opens, usize::from(event == "open"), "{event}");
        }
    }

    #[test]
    fn pairing_keeps_the_chosen_take_at_capacity_but_never_reuses_its_labels_for_a_new_take() {
        use super::super::take::example;
        let mut desk = Comparison::default();
        desk.examples();
        for i in 2..RECENT {
            desk.finished(Ok(example(&format!("2026-12-27-11320{i}"), 10.0, None)));
        }
        let oldest = "2026-12-27-113010";
        desk.next_with = Some(oldest.into());
        desk.finished(Ok(example("2026-12-27-113240", 10.0, None)));
        assert_eq!(desk.recent.len(), RECENT);
        let a = &desk.recent[desk.pick[0]];
        assert_eq!((a.take.name.as_str(), a.label), (oldest, "Bright"));
        desk.next_with = Some(oldest.into());
        desk.finished(Ok(example(oldest, 9.0, None)));
        let [a, b] = desk.pick.map(|i| &desk.recent[i]);
        assert_ne!(a.take.name, b.take.name);
        assert_eq!((b.label, b.gesture, b.start), ("Synth input", None, 0.0));
    }

    #[test]
    fn saved_page_links_only_the_two_original_synth_stems() {
        let root = std::env::temp_dir().join(format!("ps3300-two-keys-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let mut desk = Comparison::default();
        desk.examples();
        for c in &mut desk.recent {
            let folder = root.join(&c.take.name);
            fs::create_dir(&folder).unwrap();
            let n = 160_000;
            let m = json!({
                "format":"ps3300-session","version":1,"state":"stopped","name":c.take.name,
                "stems":[{"name":"synth","file":"synth.wav","samples":n,"sample_rate":16000,"lost_samples":0,"reached_cap":false},
                         {"name":"mic","file":"mic.wav"},{"name":"vocoder","file":"vocoder.wav"}],
                "events":[{"arguments":"private string"}]
            });
            fs::write(folder.join("manifest.json"), m.to_string()).unwrap();
            wav::write_mono(&folder.join("synth.wav"), &vec![0.; n], 16000).unwrap();
            c.take = inspect(&root, &folder).unwrap();
        }
        let pair = desk.pick.map(|i| &desk.recent[i]);
        let wave = root.join(&pair[1].take.name).join("synth.wav");
        let moved = root.join("away.wav");
        fs::rename(&wave, &moved).unwrap();
        let refusal = save_pair(&root, pair).unwrap_err();
        assert_eq!(refusal.good_side, Some(0));
        assert_eq!(save_pair(&root, [pair[1], pair[0]]).unwrap_err().good_side, Some(1));
        let also_moved = root.join(&pair[0].take.name).join("synth.wav");
        let outside = root.join("away-a.wav");
        fs::rename(&also_moved, &outside).unwrap();
        assert_eq!(save_pair(&root, pair).unwrap_err().good_side, None);
        fs::rename(&outside, &also_moved).unwrap();
        // Refresh the test fixture only. In Stage the original stamp is
        // required for every save, even after a file comes back.
        let mut first = pair[0].clone();
        first.take = inspect(&root, &root.join(&first.take.name)).unwrap();
        let pair = [&first, pair[1]];
        {
            use egui_kittest::{Harness, kittest::Queryable};
            for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
                let mut review = Comparison::default();
                review.finished(Ok(pair[0].take.clone()));
                review.finished(Ok(pair[1].take.clone()));
                for (i, c) in pair.iter().enumerate() {
                    review.recent[review.pick[i]] = (*c).clone();
                }
                let (tx, saved) = mpsc::channel();
                review.pending = Some(Pending { panic: 5, saved });
                tx.send(Err(save_pair(&root, pair).unwrap_err())).unwrap();
                review.poll(5, false, |_| panic!("missing B opened a player"));
                let mut h = Harness::builder().with_size(size).build_ui_state(|ui, desk| desk.window(ui.ctx(), None, None, 5), review);
                h.run_steps(3);
                let action = "Pair next recording with A";
                assert!(h.query_by_label(action).is_some(), "no recovery for missing B");
                let bounds = h.get_by_label("Compare keyboard takes").rect();
                assert!(bounds.contains_rect(h.get_by_label(&refusal.reason).rect()));
                assert!(bounds.contains_rect(h.get_by_label(action).rect()));
                h.get_by_label(action).click();
                h.run_steps(3);
                let bounds = h.get_by_label("Compare keyboard takes").rect();
                assert!(bounds.top() > 82.0 && bounds.bottom() < size[1], "{bounds:?}");
                h.get_by_label("Cancel pairing").click();
                h.run_steps(3);
                assert!(h.state().next_with.is_none());
                h.get_by_label(action).click();
                h.run_steps(3);
                h.get_by_label("Done").click();
                h.run_steps(3);
                let desk = h.state_mut();
                desk.finished(Err("Unfinished".into()));
                desk.finished(Ok(super::super::take::example("2026-12-27-113200", 15.0, None)));
                let [a, b] = desk.pick.map(|i| &desk.recent[i]);
                assert_eq!((a.take.name.as_str(), a.label, a.gesture, a.start), ("2026-12-27-113010", "Bright", Some("Chord size"), 1.5));
                assert_eq!((b.take.name.as_str(), b.label, b.gesture), ("2026-12-27-113200", "Synth input", None));
                desk.finished(Ok(super::super::take::example("2026-12-27-113300", 16.0, None)));
                assert_eq!(desk.recent[desk.pick[0]].take.name, "2026-12-27-113200");
            }
        }
        assert!(fs::read_dir(&root).unwrap().all(|f| f.unwrap().path().extension().is_none_or(|x| x != "html")));
        fs::rename(&moved, &wave).unwrap();
        let refusal = refusal.reason;
        assert!(refusal.contains("B") && refusal.contains(&pair[1].take.name) && refusal.contains("synth.wav"), "{refusal}");
        let mut back = pair[1].clone();
        back.take = inspect(&root, &root.join(&back.take.name)).unwrap();
        let pair = [pair[0], &back];
        let file = save_pair(&root, pair).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o077, 0);
        let html = fs::read_to_string(&file).unwrap();
        assert_eq!(html.matches("<audio controls preload=\"none\"").count(), 2);
        for bad in ["autoplay", "mic.wav", "vocoder.wav", "private string", "manifest.json", root.to_str().unwrap()] {
            assert!(!html.contains(bad), "{bad}");
        }
        for (i, start) in ["4.5", "5"].iter().enumerate() {
            let card = html.split("<article").nth(i + 1).unwrap().split("</article>").next().unwrap();
            assert!(card.contains(pair[i].label) && card.contains(&format!("./{}/synth.wav", pair[i].take.name)));
            assert!(card.contains(["Bright · Chord size", "Low · Speed"][i]));
            assert!(card.contains(&format!("data-start=\"{start}\" data-seconds=\"2\"")));
        }
        let wave = root.join(&pair[1].take.name).join("synth.wav");
        fs::copy(&wave, root.join("replacement")).unwrap();
        fs::rename(root.join("replacement"), &wave).unwrap();
        assert!(save_pair(&root, pair).unwrap_err().reason.contains("changed since Stop"));
        fs::remove_dir_all(root).unwrap();
    }
}
