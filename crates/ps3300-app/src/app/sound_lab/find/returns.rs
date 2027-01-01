//! Private file review. The worker owns only a copy of the analyzed phrase
//! and selected paths. Switching away, PANIC, a new MIDI owner or playback
//! cannot change a saved comparison. It finishes while hidden and publishes
//! only to this selection. Back, cancellation, a new source and app teardown
//! drop the receiver and signal the reader. No device or session is opened.
use super::*;
use crate::{
    app::pick_file,
    motion_review::{
        self,
        evidence::{Report, Verdict},
    },
};
use evolution::{DETAIL_MS, PathFit};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type ResultSet = Result<(Report, String, [u8; 3]), String>;

struct Reading {
    cancel: Arc<AtomicBool>,
    result: Receiver<ResultSet>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct Comparison {
    pub(super) open: bool,
    picker: Option<Receiver<Vec<PathBuf>>>,
    pasted: String,
    reading: Option<Reading>,
    paths: Vec<PathBuf>,
    report: Option<(Report, String, [u8; 3])>,
    error: String,
}

// The old companion logs don't identify the reference. Two four-second
// phrases can share all three notes and times. Both standard and survey
// use the same key-dependent cutoff path. Compare the accepted moves with
// that path before aligning any audio. This is a consistency check, not
// proof of the source or of the notes heard on the return.
fn verify(fit: &PathFit, log: &serde_json::Value, keys: [u8; 3]) -> Result<(), String> {
    use ps3300_core::codec::unit_to_cc;
    let mut seen = [false; 3];
    let mut values = [None; 3];
    let mut changes = 0;
    let rows = log["messages"].as_array().ok_or("Missing control log")?;
    for row in rows {
        if row[4] != "cc" || row[7] != "accepted" {
            continue;
        }
        let [status, control, value] = motion_review::log::wire_bytes(row).ok_or("Missing control")?;
        if control != pn::DLPF_CUTOFF || !(0xb0..=0xb2).contains(&status) {
            continue;
        }
        let elapsed = row[2].as_f64().ok_or("Missing control time")?;
        if elapsed < 400. {
            continue;
        }
        let t = (elapsed - 400.) / DETAIL_MS as f64;
        let i = t as usize;
        if i >= fit.detail.len() {
            continue;
        }
        let p = usize::from(status - 0xb0);
        let at = |index: usize| f64::from(unit_to_cc(fit.detail[index].0.cutoff_on(p, keys[p]) as f32));
        let (a, b) = (at(i), at((i + 1).min(fit.detail.len() - 1)));
        // Allow rounding and the interval from interpolation to MIDI handoff.
        if (a + (b - a) * t.fract() - f64::from(value)).abs() > 2. {
            return Err(format!(
                "{} cutoff differs at {:.0} ms. Check the reference and section.",
                UNITS[p],
                elapsed - 400.
            ));
        }
        if values[p].replace(value).is_some_and(|v| v != value) {
            changes += 1;
        }
        seen[p] = true;
    }
    if seen.contains(&false) || changes < 3 {
        return Err("Too little cutoff movement to check this phrase across all three panels.".into());
    }
    Ok(())
}

fn filename(path: &Path) -> &str {
    path.file_name().and_then(|s| s.to_str()).unwrap_or("Recording")
}

const PATH_LIMIT: usize = 32_768;

fn pasted_path(line: &str) -> &str {
    line.trim().trim_matches('"')
}

// Retry must address the exact files selected. A native path can contain
// a newline or end in a character the paste field would strip. In that
// case still check the originals, but never offer a changed or partial list.
fn editable_paths(paths: &[PathBuf]) -> Option<String> {
    let mut lines = Vec::new();
    let mut left = PATH_LIMIT;
    for path in paths {
        let line = path.to_str()?;
        if line.is_empty() || line.contains(['\r', '\n']) || pasted_path(line) != line {
            return None;
        }
        left = left.checked_sub(line.chars().count() + usize::from(!lines.is_empty()))?;
        lines.push(line);
    }
    Some(lines.join("\n"))
}

impl Comparison {
    fn refuse(&mut self, why: String) {
        tracing::warn!("Saved take comparison refused: {why}");
        self.error = why;
    }

    fn read(&mut self, paths: Vec<PathBuf>, fit: &PathFit) {
        self.report = None;
        self.paths.clear();
        self.error.clear();
        if !matches!(paths.len(), 4 | 6) {
            self.refuse(format!(
                "Selected {} {}. Choose two or three takes of each sound.",
                paths.len(), if paths.len() == 1 { "file" } else { "files" }
            ));
            return;
        }
        let (tx, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let fit = fit.clone();
        self.paths.clone_from(&paths);
        let start = std::thread::Builder::new()
            .name("compare-takes".into())
            .spawn(move || {
                let outcome =
                    motion_review::review(&fit.source, &paths, &flag, |log, keys| verify(&fit, log, keys));
                let _ = tx.send(outcome);
            });
        match start {
            Ok(_) => self.reading = Some(Reading { cancel, result }),
            Err(e) => self.refuse(format!("Could not start the comparison. {e}")),
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        fit: &PathFit,
        path: &str,
        span: Option<ReferenceSpan>,
        cursor: &mut usize,
    ) {
        let back = ui
            .horizontal_wrapped(|ui| {
                let back = ui.button("Back to draft").clicked();
                ui.colored_label(VFD_CYAN, "SAVED TAKES   A / B");
                back
            })
            .inner;
        if back {
            *self = Self::default();
            return;
        }
        let at = span
            .and_then(|s| s.first_pitch_s)
            .map(|t| format!("  ·  first pitch {t:.2} s"))
            .unwrap_or_default();
        ui.label(format!(
            "{}{at}",
            filename(Path::new(path.trim().trim_matches('"')))
        ))
        .on_hover_text(path);
        if let Some(rx) = &self.picker {
            match rx.try_recv() {
                Ok(paths) => {
                    self.pasted = editable_paths(&paths).unwrap_or_default();
                    self.read(paths, fit);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
                Err(mpsc::TryRecvError::Empty) => {
                    ui.label("Choosing recordings…");
                    return;
                }
            }
            self.picker = None;
        }
        if let Some(reader) = &self.reading {
            match reader.result.try_recv() {
                Ok(Ok(done)) => self.report = Some(done),
                Ok(Err(why)) => self.refuse(why),
                Err(mpsc::TryRecvError::Disconnected) => self.refuse("Reading stopped. Try again.".into()),
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(format!("Checking {} takes and logs…", self.paths.len()));
                        if ui.button("Cancel").clicked() {
                            self.reading = None;
                        }
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return;
                }
            }
            self.reading = None;
        }
        if let Some((report, order, keys)) = &self.report {
            show_report(ui, report, order, *keys, &self.paths, cursor);
            if ui.button("Choose another set").clicked() {
                *self = Self {
                    open: true,
                    ..Default::default()
                };
            }
            return;
        }

        ui.separator();
        ui.label("Unmeasured  ·  Compare a recorded phrase");
        if self.error.is_empty() {
            ui.label("A   Play standard        B   Play my synth");
            ui.label("Choose two or three original synth WAVs of each. Use the same section with Auto filter timing off.");
            ui.label("Keep each _sends.json beside its WAV. The logs identify A and B.");
        } else {
            home_short::label(ui, Some(WARN_ORANGE), &self.error);
        }
        if pick_file::HAS_DIALOG && ui.button("Choose takes…").clicked() {
            self.picker = pick_file::takes(ui.ctx());
            if self.picker.is_none() {
                self.refuse("Could not open the file picker. Paste the paths below.".into());
            }
        }
        let title = ui.label(if self.error.is_empty() || self.pasted.is_empty() {
            "Or paste WAV paths, one per line"
        } else {
            "Restore the files or edit the paths, then check again."
        });
        // A single long path can wrap over several lines in the narrow
        // window. Keep the problem and retry action beside the list.
        egui::ScrollArea::vertical().id_salt("take_paths").max_height(120.).show(ui, |ui| {
            self.path_list(ui, title.id);
        });
        let paths = self
            .pasted
            .lines()
            .map(pasted_path)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !paths.is_empty() && self.picker.is_none(),
                    egui::Button::new("Check paths"),
                )
                .clicked()
            {
                self.read(paths, fit);
            }
            ui.label("Silent  ·  No recording or edits");
        });
    }

    fn path_list(&mut self, ui: &mut Ui, title: egui::Id) {
        let mut typed = home_short::shown(&self.pasted);
        let shortened = typed != self.pasted;
        let mut list = ui
            .add(
                egui::TextEdit::multiline(&mut typed)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .char_limit(PATH_LIMIT),
            )
            .labelled_by(title);
        if shortened {
            list = list.on_hover_text(&self.pasted);
        }
        if list.changed() {
            self.pasted = home_short::whole(&typed);
            if home_short::shown(&self.pasted) != typed {
                // Drawn again before it is on screen.
                ui.ctx().request_discard("whole paths were pasted");
            }
        }
    }

    #[cfg(test)]
    pub(super) fn test_paste_box(&mut self, ui: &mut Ui) {
        let title = ui.label("Paths");
        self.path_list(ui, title.id);
    }

    #[cfg(test)]
    pub(super) fn test_pasted(&self) -> &str {
        &self.pasted
    }
}

fn next_gap(frames: &[Option<[usize; 2]>], cursor: usize, repeats: usize) -> Option<usize> {
    let gap = |i: usize| frames[i].is_some_and(|n| n != [repeats; 2]);
    (1..=frames.len())
        .map(|step| (cursor + step) % frames.len())
        .find(|&i| gap(i) && (i == 0 || !gap(i - 1)))
}

fn show_report(
    ui: &mut Ui,
    report: &Report,
    order: &str,
    keys: [u8; 3],
    paths: &[PathBuf],
    cursor: &mut usize,
) {
    let n = order.len() / 2;
    let none = report.frames.iter().filter(|f| **f == Some([0, 0])).count();
    *cursor = (*cursor).min(report.frames.len() - 1);
    let title = match report.verdict {
        Some(Verdict::Better) => "B was closer on both measures",
        Some(Verdict::CoverageLoss(_)) => "B missed some frames measured in A",
        _ => "No clear winner across repeats",
    };
    ui.colored_label(VFD_CYAN, RichText::new(title).strong());
    ui.label(format!(
        "{}/{} voiced frames in all takes  ·  {none} missed by all",
        report.common, report.voiced
    ));
    let (rect, hit) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(100.), 54.),
        egui::Sense::click_and_drag(),
    );
    let draw = ui.painter_at(rect);
    draw.rect_filled(rect, 3., egui::Color32::from_gray(16));
    let left = rect.left() + 19.;
    let step = (rect.right() - left) / report.frames.len() as f32;
    if let Some(pos) = hit.interact_pointer_pos() {
        *cursor = (((pos.x - left) / step) as usize).min(report.frames.len() - 1);
    }
    for (k, label) in ["A", "B"].iter().enumerate() {
        let y = rect.top() + k as f32 * 26. + 25.;
        draw.text(
            egui::pos2(rect.left() + 5., y - 11.),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::monospace(13.),
            VFD_CYAN,
        );
        for (i, frame) in report.frames.iter().enumerate() {
            let Some(counts) = frame else { continue };
            let x = left + step * (i as f32 + 0.5);
            let color = if counts[k] == n { VFD_CYAN } else { AGENT_AMBER };
            draw.vline(
                x,
                y - 3. - 18. * counts[k] as f32 / n as f32..=y,
                (step * 0.85, color),
            );
        }
    }
    draw.vline(
        left + step * (*cursor as f32 + 0.5),
        rect.y_range(),
        (1.5, egui::Color32::WHITE),
    );
    ui.horizontal_wrapped(|ui| {
        let next = next_gap(&report.frames, *cursor, n);
        if ui
            .add_enabled(next.is_some(), egui::Button::new("Next gap"))
            .clicked()
            && let Some(i) = next
        {
            *cursor = i;
        }
        ui.monospace(format!("{} ms", *cursor as u64 * DETAIL_MS));
        if let Some([a, b]) = report.frames[*cursor] {
            ui.monospace(format!("A {a}/{n}   B {b}/{n}"));
        } else {
            ui.label("Unvoiced reference");
        }
    });
    ui.label("Gold marks missing estimates. Time starts at first pitch.");
    for (group, name) in [('A', "Standard"), ('B', "My synth")] {
        let (mut shape, mut motion) = (0., 0.);
        for (_, score) in order.chars().zip(&report.scores).filter(|(c, _)| *c == group) {
            shape += score.shape;
            motion += score.motion;
        }
        ui.monospace(format!(
            "{group} {name}   Shape {:.2}   Movement {:.2} dB",
            shape / n as f64,
            motion / n as f64
        ));
    }
    ui.label("Lower is closer on shared frames. Judge clarity by ear.");
    ui.label("Saved recordings only. The draft is unmeasured.");
    ui.collapsing("Notes and evidence", |ui| {
        ui.label(format!(
            "Accepted keys   LEFT {}   CENTER {}   RIGHT {}",
            keys[0], keys[1], keys[2]
        ));
        ui.label(
            "The logs match this cutoff movement. Confirm the original source and untrimmed recordings.",
        );
        for (group, missed) in ['A', 'B'].into_iter().zip(report.missed) {
            ui.label(format!(
                "{group} missed {} frames present in the other group. {} differed every time.",
                missed.any, missed.consistent
            ));
        }
        for ((path, group), count) in paths.iter().zip(order.chars()).zip(&report.coverage) {
            ui.label(format!(
                "{group}   {count}/{}   {}",
                report.voiced,
                filename(path)
            ))
            .on_hover_text(path.display().to_string());
        }
    });
}

#[cfg(test)]
impl Ps3300App {
    /// Deliver a native picker reply, or drop its sender like Cancel.
    pub(crate) fn test_take_selection(&mut self, paths: Option<Vec<PathBuf>>) {
        let (tx, rx) = mpsc::channel();
        self.lab.finder.reference.takes.picker = Some(rx);
        if let Some(paths) = paths {
            tx.send(paths).unwrap();
        }
    }

    // Synthetic audio and original log format for a window-level read,
    // with a deliberate half-second hole in just the first B.
    pub(crate) fn test_write_comparison(&self, dir: &Path) -> String {
        use serde_json::json;
        let fit = &self.lab.finder.reference.motion;
        let mut paths = Vec::new();
        for (i, group) in "ABBA".chars().enumerate() {
            let id = 1_700_000_000_000_000_000u64 + (i as u64) * 10_000_000_000;
            let path = dir.join(format!("take-{id}.wav"));
            let samples = (0..16_000 * 56 / 10)
                .map(|n| {
                    if i == 1 && (32000..40000).contains(&n) {
                        return 0.;
                    }
                    let phase = std::f32::consts::TAU * 130.8 * n as f32 / 16000. + i as f32;
                    0.2 * phase.sin() + 0.1 * (phase * 2.).sin()
                })
                .collect::<Vec<_>>();
            ps3300_audio::wav::write_mono(&path, &samples, 16_000).unwrap();
            let mut log = motion_review::fixture(id, fit.detail.len());
            if group == 'B' {
                log["playback"] = json!("WAV fast detail · my synth");
            }
            let rows = log["messages"].as_array_mut().unwrap();
            let tail = rows.split_off(4);
            for (step, (target, _)) in fit.detail.iter().enumerate() {
                let ms = step * 25 + 400;
                for (panel, key) in [48, 48, 72].iter().enumerate() {
                    let cc = ps3300_core::codec::unit_to_cc(target.cutoff_on(panel, *key) as f32);
                    rows.push(json!([
                        rows.len() + 1,
                        ms + 1000,
                        ms,
                        0,
                        "cc",
                        format!("B{panel} 27 {cc:02X}"),
                        3,
                        "accepted"
                    ]));
                }
            }
            for mut row in tail {
                row[0] = json!(rows.len() + 1);
                rows.push(row);
            }
            let count = rows.len();
            log["sent"]["cc"] = json!(count - 6);
            log["gaps"]["count"] = json!(count - 1);
            std::fs::write(dir.join(format!("take-{id}_sends.json")), log.to_string()).unwrap();
            paths.push(path.display().to_string());
        }
        paths.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picker_cannot_turn_one_path_into_more_or_reuse_the_previous_set() {
        #[cfg(unix)]
        use std::os::unix::ffi::OsStrExt;

        for path in [
            PathBuf::from("/tmp/a.wav\n/tmp/b.wav"),
            PathBuf::from("/tmp/a.wav "),
            PathBuf::from("/tmp/a.wav\""),
            PathBuf::from("a".repeat(PATH_LIMIT + 1)),
            #[cfg(unix)]
            PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/\xff.wav")),
        ] {
            let (tx, rx) = mpsc::channel();
            tx.send(vec![path]).unwrap();
            let mut view = Comparison {
                open: true,
                picker: Some(rx),
                pasted: "old.wav".into(),
                ..Default::default()
            };
            let mut ui = egui_kittest::Harness::new_ui(|ui| {
                view.show(ui, &PathFit::default(), "first.wav", None, &mut 0);
            });
            ui.run_steps(2);
            drop(ui);
            assert!(view.pasted.is_empty());
            assert!(view.error.contains("Selected 1 file."));
        }
    }

    #[test]
    fn wrong_reference_or_sparse_control_log_cannot_pass() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice/paired_A.wav");
        let (goal, _, frames) = ps3300_audio::wav::reference_detail(&path).unwrap();
        let fit = evolution::learn(&frames, goal);
        let keys = [48, 48, 72];
        let mut j = json!({"messages":[]});
        assert!(verify(&fit, &j, keys).is_err());
        for i in 0..fit.detail.len() - 1 {
            for (p, key) in keys.iter().enumerate() {
                let value = (fit.detail[i].0.cutoff_on(p, *key) * 127.).round() as u8;
                j["messages"].as_array_mut().unwrap().push(json!([
                    i,
                    0,
                    400 + i * 25,
                    0,
                    "cc",
                    format!("B{p} 27 {value:02X}"),
                    3,
                    "accepted"
                ]));
            }
        }
        verify(&fit, &j, keys).unwrap();
        j["messages"][1][5] = json!("B1 27 00");
        assert!(verify(&fit, &j, keys).is_err());
    }

    #[test]
    fn leaving_comparison_cancels_the_old_reader_and_rejects_a_late_result() {
        let (tx, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut view = Comparison {
            open: true,
            reading: Some(Reading {
                cancel: cancel.clone(),
                result,
            }),
            ..Default::default()
        };
        let mut ui = egui_kittest::Harness::new_ui(|ui| {
            view.show(ui, &PathFit::default(), "first.wav", None, &mut 0);
        });
        use egui_kittest::kittest::Queryable;
        ui.get_by_label("Back to draft").click();
        ui.run_steps(3);
        drop(ui);
        assert!(!view.open);
        assert!(cancel.load(Ordering::Acquire));
        assert!(tx.send(Err("stale".into())).is_err());
    }

    #[test]
    fn gap_walk_skips_silence_and_wraps_at_the_last_frame() {
        let frames = [None, Some([0, 0]), Some([2, 2]), Some([1, 2])];
        assert_eq!(next_gap(&frames, 3, 2), Some(1));
        assert_eq!(next_gap(&frames, 1, 2), Some(3));
        assert_eq!(next_gap(&frames[..1], 0, 2), None);
        let run = [Some([1, 2]), Some([1, 2]), None, Some([0, 0])];
        assert_eq!(next_gap(&run, 0, 2), Some(3));
    }
}
