//! A movement the player shows on the synth: the control changes it sends between "watch me" and
//! "done", kept with their times and offered back as a path for each control.
//!
//! A path is what came and no more. Two reports of one control at most [`TURN_GAP`] apart are one
//! turn, and the line between them is the path. After a longer silence the control is taken to have
//! rested, so the path holds the last value and steps to the next. Where every report of a control
//! stands alone, only the ends of its moves are known ([`Path::followed`] is false): the way
//! between them is not made up.
//!
//! Times are those the MIDI port gave each message, on a grid of [`GRID_MS`]. Values are the 7-bit
//! ones the synth sends.
//!
//! What ends a watch: "done", another "watch me", and nothing else. After [`MAX_MS`] it keeps no
//! more moves, since a trajectory lasts no longer than that, and says so. A sound loaded meanwhile
//! drops what was shown before it: those moves were made on another sound.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::hardware::{CcTarget, HardwarePatch};
use crate::policy::field_name;
use crate::semantic::SemanticPatch;
use crate::state::SynthEngineState;
use crate::trajectory::{EasingCurve, TrajectoryKeyframe, TrajectorySpec};

/// Two reports this close are one turn of the knob. The same figure as the MIDI worker uses to
/// follow a volume knob under a run: a starting value, not measured on the synth.
pub const TURN_GAP: Duration = Duration::from_millis(250);
/// The grid the moves are kept on: 100 a second, as the trajectory player ticks.
pub const GRID_MS: u64 = 10;
/// The longest movement kept: the longest trajectory.
pub const MAX_MS: u64 = 60_000;
/// The shortest trajectory.
const MIN_MS: u64 = 100;

/// One control change the synth sent, `ms` after the watch began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Move {
    ms: u64,
    target: CcTarget,
    cc: u8,
    value: u8,
}

/// A watch under way.
#[derive(Debug, Clone)]
pub struct Watch {
    began: Instant,
    /// The sound when it began.
    from: HardwarePatch,
    loads: u64,
    moves: Vec<Move>,
    /// Whether moves came after [`MAX_MS`].
    too_long: bool,
}

/// One control's way: straight lines between its points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub target: CcTarget,
    pub cc: u8,
    /// (milliseconds, 7-bit value), the first at 0.
    pub points: Vec<(u64, u8)>,
    /// Whether the synth reported it as it turned. False with two ends only.
    pub followed: bool,
}

/// What was shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    /// The sound it was shown on.
    from: HardwarePatch,
    /// From "watch me" to the last move.
    pub ms: u64,
    pub paths: Vec<Path>,
    /// Whether it went on longer than is kept.
    pub too_long: bool,
}

impl Path {
    /// The way through `reports`, (milliseconds, value) in time order, from `start`.
    fn through(target: CcTarget, cc: u8, start: u8, reports: &[(u64, u8)]) -> Self {
        let gap = TURN_GAP.as_millis() as u64;
        let followed = reports.windows(2).any(|w| w[1].0 - w[0].0 <= gap && w[0].1 != w[1].1);
        let mut points = vec![(0, start)];
        for (i, &(ms, value)) in reports.iter().enumerate() {
            let (before, held) = points[points.len() - 1];
            if (i == 0 || ms - before > gap) && ms >= before + 2 * GRID_MS {
                points.push((ms - GRID_MS, held));
            }
            if ms == before {
                points.pop();
            }
            points.push((ms, value));
        }
        Path { target, cc, points: thinned(&points), followed }
    }

    /// Its value `ms` into the movement, held after its last point.
    pub fn at(&self, ms: u64) -> f64 {
        let after = self.points.partition_point(|p| p.0 <= ms);
        let last = self.points[after.saturating_sub(1)];
        match self.points.get(after) {
            Some(next) => f64::from(last.1) + (f64::from(next.1) - f64::from(last.1)) * (ms - last.0) as f64 / (next.0 - last.0) as f64,
            None => f64::from(last.1),
        }
    }

    pub fn name(&self) -> String {
        field_name(self.target, self.cc)
    }
}

/// The fewest of `points` whose lines stay within one step of every one of them.
fn thinned(points: &[(u64, u8)]) -> Vec<(u64, u8)> {
    let (first, last) = (points[0], points[points.len() - 1]);
    let off = |p: &(u64, u8)| {
        let line = f64::from(first.1) + (f64::from(last.1) - f64::from(first.1)) * (p.0 - first.0) as f64 / (last.0 - first.0).max(1) as f64;
        (f64::from(p.1) - line).abs()
    };
    let far = (1..points.len().saturating_sub(1)).max_by(|&a, &b| off(&points[a]).total_cmp(&off(&points[b])));
    match far.filter(|&i| off(&points[i]) > 1.0) {
        Some(i) => {
            let mut out = thinned(&points[..=i]);
            out.pop();
            out.extend(thinned(&points[i..]));
            out
        }
        None if points.len() > 1 => vec![first, last],
        None => vec![first],
    }
}

impl Shown {
    /// The movement as a trajectory for the player, or why there is none. Every control it moves is
    /// set at every keyframe, since one left out of a keyframe stands still up to it.
    pub fn trajectory(&self, name: &str) -> Result<TrajectorySpec, String> {
        if self.paths.is_empty() {
            return Err("the synth sent no control change between watch and done, so there is nothing to play".into());
        }
        let mut times: Vec<u64> = self.paths.iter().flat_map(|p| p.points.iter().map(|x| x.0)).collect();
        times.sort_unstable();
        times.dedup();
        let duration_ms = self.ms.max(MIN_MS);
        let moved = |t: CcTarget, cc: u8| self.paths.iter().any(|p| (p.target, p.cc) == (t, cc));
        let keyframes = times.into_iter().map(|ms| {
            let mut patch = self.from.clone();
            for p in &self.paths {
                patch.set(p.target, p.cc, p.at(ms).round() as u8);
            }
            TrajectoryKeyframe {
                time_norm: ms as f32 / duration_ms as f32,
                easing: EasingCurve::Linear,
                patch_target: SemanticPatch::from_hardware(&patch).only(moved),
                note_events: Vec::new(),
                physical: None,
            }
        });
        Ok(TrajectorySpec {
            name: name.to_string(),
            duration_ms,
            keyframes: keyframes.collect(),
            audition_notes: Vec::new(),
            release_notes_at_end: true,
        })
    }

    /// Each control's path in seconds and in the units a patch has.
    pub fn json(&self) -> Value {
        let value = |p: &Path, cc_value: u8| {
            let mut patch = self.from.clone();
            patch.set(p.target, p.cc, cc_value);
            let one = json!(SemanticPatch::from_hardware(&patch).only(|t, cc| (t, cc) == (p.target, p.cc)));
            // The one field of the one unit in it.
            let field = one.as_object().and_then(|units| units.values().next()?.as_object()?.values().next().cloned());
            match field {
                Some(Value::Array(pots)) => crate::cc::panel::TEMPERAMENT.iter().position(|&cc| cc == p.cc).and_then(|k| pots.get(k).cloned()),
                other => other,
            }
        };
        let paths: Vec<Value> = self.paths.iter().map(|p| {
            json!({
                "control": p.name(),
                "points": p.points.iter().map(|&(ms, v)| json!({ "at_s": ms as f64 / 1000.0, "value": value(p, v), "cc": v })).collect::<Vec<_>>(),
                "way": if p.followed { "followed as it turned" } else { "two ends only: the synth reported where it came to rest and not the way there" },
            })
        }).collect();
        json!({ "length_s": self.ms as f64 / 1000.0, "paths": paths, "cut_at_60_s": self.too_long })
    }
}

impl SynthEngineState {
    /// "Watch me": keep what the synth sends from `now`. One under way begins again.
    pub fn watch(&mut self, now: Instant) {
        self.watching = Some(Watch { began: now, from: self.own_patch(), loads: self.sounds_loaded, moves: Vec::new(), too_long: false });
    }

    /// The person turned `cc` of `target` on the synth to `value` at `at`. Call it before the live
    /// patch takes the value.
    pub fn shown(&mut self, target: CcTarget, cc: u8, value: u8, at: Instant) {
        let (loads, patch) = (self.sounds_loaded, self.own_patch());
        let Some(w) = &mut self.watching else { return };
        // It arrived before the watch began and was read after it.
        let Some(since) = at.checked_duration_since(w.began) else { return };
        if w.loads != loads {
            (w.loads, w.from) = (loads, patch);
            w.moves.clear();
        }
        let ms = (since.as_millis() as u64 + GRID_MS / 2) / GRID_MS * GRID_MS;
        if ms > MAX_MS {
            w.too_long = true;
            return;
        }
        // The last value on a grid step is where the control stood at its end.
        w.moves.retain(|m| (m.ms, m.target, m.cc) != (ms, target, cc));
        w.moves.push(Move { ms, target, cc, value });
    }

    /// How long the watch has gone on at `now` and how many controls moved in it; `None` with none.
    pub fn watching(&self, now: Instant) -> Option<(Duration, usize)> {
        let first = |w: &Watch, i: usize| !w.moves[..i].iter().any(|m| (m.target, m.cc) == (w.moves[i].target, w.moves[i].cc));
        self.watching.as_ref().map(|w| (now.saturating_duration_since(w.began), (0..w.moves.len()).filter(|&i| first(w, i)).count()))
    }

    /// "Done": what was shown. `None` with no watch.
    pub fn watched(&mut self) -> Option<Shown> {
        let w = self.watching.take()?;
        let mut paths: Vec<Path> = Vec::new();
        for m in &w.moves {
            if paths.iter().any(|p| (p.target, p.cc) == (m.target, m.cc)) {
                continue;
            }
            let mut reports: Vec<(u64, u8)> = w.moves.iter().filter(|o| (o.target, o.cc) == (m.target, m.cc)).map(|o| (o.ms, o.value)).collect();
            reports.sort_by_key(|r| r.0);
            paths.push(Path::through(m.target, m.cc, w.from.get(m.target, m.cc), &reports));
        }
        let ms = w.moves.iter().map(|m| m.ms).max().unwrap_or(0);
        Some(Shown { from: w.from, ms, paths, too_long: w.too_long })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::panel;

    const CENTER: CcTarget = CcTarget::Panel(1);

    /// Show `moves`, (milliseconds, target, cc, value), on a sound with every cutoff at 40.
    fn show(moves: &[(u64, CcTarget, u8, u8)]) -> (SynthEngineState, Shown) {
        let mut s = SynthEngineState::default();
        s.edit("start", |hw| (0..3).for_each(|p| hw.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, 40)));
        let t0 = Instant::now();
        s.watch(t0);
        for &(ms, target, cc, value) in moves {
            s.shown(target, cc, value, t0 + Duration::from_millis(ms));
            s.set_cc_live(target, cc, value);
        }
        let shown = s.watched().unwrap();
        (s, shown)
    }

    /// The sound the trajectory of `shown` gives `ms` into it, on the CC grid.
    fn played(shown: &Shown, ms: u64) -> HardwarePatch {
        let spec = shown.trajectory("shown").unwrap();
        let run = spec.resolve(&SemanticPatch::from_hardware(&HardwarePatch::default())).unwrap();
        let mut patch = HardwarePatch::default();
        run.sample(ms as f32 / run.duration_ms as f32).write_into(&mut patch);
        patch
    }

    /// A knob the synth reports as it turns is followed: its path has few points, every report is
    /// within a step of it, and the trajectory player plays the same way back.
    #[test]
    fn a_reported_turn_becomes_a_path_that_plays_back() {
        // Up from 40 to 100 in 0.6 s after half a second, a rest, and down to 70 in 0.3 s.
        let up = (0..=60u64).map(|k| (500 + k * 10, CENTER, panel::DLPF_CUTOFF, 40 + k as u8));
        let down = (1..=30u64).map(|k| (2000 + k * 10, CENTER, panel::DLPF_CUTOFF, 100 - k as u8));
        let moves: Vec<_> = up.chain(down).collect();
        let (_, shown) = show(&moves);
        assert_eq!((shown.ms, shown.paths.len()), (2300, 1));
        let path = &shown.paths[0];
        assert!(path.followed && path.points.len() <= 6, "{:?}", path.points);
        for &(ms, _, _, value) in &moves {
            assert!((path.at(ms) - f64::from(value)).abs() <= 1.0, "{ms} ms: {} for {value}", path.at(ms));
            let back = played(&shown, ms).get(CENTER, panel::DLPF_CUTOFF);
            assert!(back.abs_diff(value) <= 2, "{ms} ms plays {back} for {value}");
        }
        assert!((path.at(1500) - 100.0).abs() <= 1.0, "it rests where it was left");
        assert_eq!(shown.json()["paths"][0]["control"], "panel_2.cutoff");
        assert_eq!(shown.json()["paths"][0]["way"], "followed as it turned");
    }

    /// Where the synth told only the ends, the path steps and says so. It holds the first value up
    /// to the second report, in the path and as it is played.
    #[test]
    fn two_ends_are_not_joined() {
        let (_, shown) = show(&[(400, CENTER, panel::DLPF_CUTOFF, 41), (1900, CENTER, panel::DLPF_CUTOFF, 110), (2500, CENTER, panel::RESO_1, 9)]);
        assert!(shown.paths.iter().all(|p| !p.followed), "{shown:?}");
        assert!((shown.paths[0].at(1800) - 41.0).abs() <= 1.0, "{:?}", shown.paths[0].points);
        assert_eq!(shown.paths[0].at(1900), 110.0);
        let cutoff = |ms| played(&shown, ms).get(CENTER, panel::DLPF_CUTOFF);
        assert!(cutoff(1850) <= 42 && cutoff(1910) >= 109, "{} then {}", cutoff(1850), cutoff(1910));
        assert!(shown.json()["paths"][0]["way"].as_str().unwrap().starts_with("two ends only"));
    }

    /// Two controls moved at once play together, and a control that was not shown is not in it.
    #[test]
    fn controls_shown_together_play_together() {
        let moves: Vec<_> = (0..=50u64)
            .flat_map(|k| [(k * 20, CENTER, panel::DLPF_CUTOFF, 40 + k as u8), (k * 20 + 10, CcTarget::Panel(0), panel::RESO_1, 100 - k as u8)])
            .collect();
        let (_, shown) = show(&moves);
        assert_eq!(shown.paths.len(), 2);
        let spec = shown.trajectory("both").unwrap();
        let first = json!(spec.keyframes[0].patch_target);
        assert_eq!(first["panel_2"].as_object().unwrap().len() + first["panel_1"].as_object().unwrap().len(), 2, "{first}");
        for ms in [200, 500, 900] {
            let patch = played(&shown, ms);
            let k = ms / 20;
            assert!(patch.get(CENTER, panel::DLPF_CUTOFF).abs_diff(40 + k as u8) <= 2);
            assert!(patch.get(CcTarget::Panel(0), panel::RESO_1).abs_diff(100 - k as u8) <= 2);
        }
    }

    /// Nothing shown is no trajectory, a sound loaded in between drops what came before it, and
    /// moves after a minute are not kept and are told.
    #[test]
    fn a_watch_keeps_only_what_can_be_played() {
        let (mut s, nothing) = show(&[]);
        assert!(nothing.trajectory("none").unwrap_err().contains("no control change"));
        let t0 = Instant::now();
        s.watch(t0);
        let at = |ms| t0 + Duration::from_millis(ms);
        s.shown(CENTER, panel::DLPF_CUTOFF, 90, at(100));
        s.load_patch("other", HardwarePatch::default());
        s.shown(CENTER, panel::RESO_1, 90, at(200));
        s.shown(CENTER, panel::RESO_1, 91, at(MAX_MS + 500));
        s.shown(CENTER, panel::RESO_1, 88, at(220));
        assert_eq!(s.watching(at(300)).map(|w| w.1), Some(1), "one knob, however often it reports");
        let shown = s.watched().unwrap();
        assert_eq!(shown.paths.iter().map(Path::name).collect::<Vec<_>>(), ["panel_2.reso_1"]);
        assert!(shown.too_long && s.watched().is_none());
    }
}
