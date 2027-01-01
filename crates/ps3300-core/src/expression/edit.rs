//! Changing a movement by hand: one function an action, and [`Draft`], which keeps the way back.
//!
//! An action changes the lane it names and nothing else. The time grid, the length and every other
//! lane stay as they were, to the last bit. One that would leave what a movement can hold is refused
//! and changes nothing, so a movement that passes [`Expression::check`] passes it after every action,
//! and nothing is cut to fit without a word.
//!
//! What a movement can hold is more than a synth can follow. Where the sound on the synth stops short
//! is `policy::falls_short`'s to say.
//!
//! In a movement that goes round, its first value and its last are one moment. Where they are equal,
//! setting one sets the other, so that it still starts over with no step.

use std::f64::consts::PI;
use std::sync::Arc;

use super::{BRIGHTNESS_OCT, Expression, LEVEL_DB, Lane, MAX_STRIKES, PITCH_ST, SILENT_DB, STRIKES_APART_S, outside, rounded};

/// How much further "Bigger" takes a lane: half as much again.
pub const BIGGER: f64 = 1.5;
/// The way back from [`BIGGER`], to the last bit for values on the lane's own steps.
pub const SMALLER: f64 = 1.0 / BIGGER;
/// How far "Smoother" looks either way, s, and at least to the next value. One pass halves a vibrato
/// of 5.5 Hz.
const SMOOTH_S: f64 = 0.06;
/// The steps a strike moves in, s: those a take's strikes are read in.
const STRIKE_STEP_S: f64 = 0.001;
/// Most steps back.
const STEPS_BACK: usize = 200;

/// What a lane's values may be, and the steps they are written in: those a take is read in.
fn law(lane: Lane) -> Option<([f64; 2], f64)> {
    match lane {
        Lane::Accent => Some((LEVEL_DB, 0.1)),
        Lane::Brightness => Some((BRIGHTNESS_OCT, 0.01)),
        Lane::Pitch => Some((PITCH_ST, 0.01)),
        Lane::Rhythm | Lane::Decay => None,
    }
}

/// Why a lane cannot go to `v`.
fn too_far(lane: Lane, v: f64) -> String {
    match lane {
        Lane::Accent if v > LEVEL_DB[1] => format!("a level of {v:.1} dB is over its loudest moment, which is 0"),
        Lane::Accent => format!("a part of it would go to {v:.1} dB, and {SILENT_DB} is silence already"),
        Lane::Brightness => format!("its brightness would go {:.2} octaves from its middle, and a movement holds {} either way", v.abs(), BRIGHTNESS_OCT[1]),
        _ => format!("its pitch would go {:.2} semitones from the key, and a movement holds {} either way", v.abs(), PITCH_ST[1]),
    }
}

impl Expression {
    /// The values of a lane that is a line over time, one every `frame_s`. None for a lane it has not,
    /// and for rhythm and decay, which are no lines.
    pub fn line(&self, lane: Lane) -> Option<&[f64]> {
        let l = &self.lanes;
        let line = match lane {
            Lane::Accent => &l.level_db,
            Lane::Brightness => &l.brightness_oct,
            Lane::Pitch => &l.pitch_st,
            Lane::Rhythm | Lane::Decay => return None,
        };
        (!line.is_empty()).then_some(line)
    }

    /// The value of `lane` nearest to `at_s`: its place in the lane.
    pub fn nearest(&self, lane: Lane, at_s: f64) -> Option<usize> {
        let last = self.line(lane)?.len() - 1;
        at_s.is_finite().then(|| ((at_s / self.frame_s).round().max(0.0) as usize).min(last))
    }

    /// Put `line`, as long as the one there is, in its place. One that goes round and closed stays
    /// closed: its last value follows its first, or its first its last where only that one moved.
    fn put(&mut self, lane: Lane, mut line: Vec<f64>) {
        let l = &mut self.lanes;
        let own = match lane {
            Lane::Accent => &mut l.level_db,
            Lane::Brightness => &mut l.brightness_oct,
            Lane::Pitch => &mut l.pitch_st,
            Lane::Rhythm | Lane::Decay => return,
        };
        let last = own.len() - 1;
        if self.repeats && own[0] == own[last] {
            if line[0] == own[0] {
                line[0] = line[last];
            } else {
                line[last] = line[0];
            }
        }
        *own = line;
    }

    /// The values of `lane`, what each may be and the steps they are written in, or why there is nothing
    /// to draw.
    fn drawn(&self, lane: Lane) -> Result<(&[f64], [f64; 2], f64), String> {
        let none = || format!("{} has no {} that can be drawn", self.name, lane.word());
        let (range, step) = law(lane).ok_or_else(none)?;
        Ok((self.line(lane).ok_or_else(none)?, range, step))
    }

    /// `lane` as each of its values goes through `to`, checked. One that moves goes to the lane's own
    /// steps, and one that does not stays as it was written.
    fn each(&mut self, lane: Lane, to: impl Fn(usize, f64) -> f64) -> Result<(), String> {
        let (line, range, step) = self.drawn(lane)?;
        let line: Vec<[f64; 2]> = line.iter().enumerate().map(|(i, &v)| [v, to(i, v)]).collect();
        let far = line.iter().map(|&[_, v]| v).filter(|&v| outside(v, range)).max_by(|a, b| a.abs().total_cmp(&b.abs()));
        if let Some(v) = far {
            return Err(too_far(lane, v));
        }
        self.put(lane, line.into_iter().map(|[was, v]| if v == was { was } else { rounded(v, step) }).collect());
        Ok(())
    }

    /// Pull value `i` of `lane` to `to`. What lies less than `reach_s` to either side comes along, the
    /// nearest almost as far: a line of many values gets one bend and no needle, and a vibrato in it
    /// goes on. With a reach of 0 no other value moves. What comes along stops at the most the lane can
    /// hold. Silence and sound do not come along with each other, so a pause stays as long as it was.
    pub fn pull(&mut self, lane: Lane, i: usize, to: f64, reach_s: f64) -> Result<(), String> {
        let (line, [lo, hi], _) = self.drawn(lane)?;
        let Some(&from) = line.get(i) else { return Err(format!("its {} has no value {i}", lane.word())) };
        let last = line.len() - 1;
        // The two ends of one that goes round are one moment.
        let round = self.repeats && line[0] == line[last];
        let reach = reach_s / self.frame_s;
        let silent = |v: f64| lane == Lane::Accent && v <= SILENT_DB;
        self.each(lane, |k, v| {
            let away = k.abs_diff(i);
            let away = if round { away.min(last - away) } else { away } as f64;
            if away == 0.0 {
                to
            } else if away < reach && silent(v) == silent(from) {
                (v + (to - from) * (0.5 + 0.5 * (PI * away / reach).cos())).clamp(lo, hi)
            } else {
                v
            }
        })
    }

    /// Draw `lane` anew along `path`, places of a time in s and a value, in a straight line from each to
    /// the next: every value from the one nearest to its first place to the one nearest to its second.
    /// Where the path comes by again, the later pass stands.
    pub fn draw(&mut self, lane: Lane, path: &[(f64, f64)]) -> Result<(), String> {
        let mut line = self.drawn(lane)?.0.to_vec();
        for w in path.windows(2) {
            let (from, to) = (w[0], w[1]);
            let (Some(a), Some(b)) = (self.nearest(lane, from.0), self.nearest(lane, to.0)) else {
                return Err(format!("{} has no {} there", self.name, lane.word()));
            };
            for (i, v) in line.iter_mut().enumerate().take(a.max(b) + 1).skip(a.min(b)) {
                let way = if a == b { 1.0 } else { (i as f64 * self.frame_s - from.0) / (to.0 - from.0) };
                *v = from.1 + (to.1 - from.1) * way.clamp(0.0, 1.0);
            }
        }
        self.each(lane, |i, _| line[i])
    }

    /// `lane` moves `by` times as far: loudness under its loudest moment, brightness around its own
    /// middle, pitch around the key's. What is silent stays silent.
    pub fn scale(&mut self, lane: Lane, by: f64) -> Result<(), String> {
        if !(by.is_finite() && by > 0.0) {
            return Err(format!("{by} times is no size"));
        }
        self.each(lane, |_, v| if lane == Lane::Accent && v <= SILENT_DB { SILENT_DB } else { v * by })
    }

    /// Each value of `lane` becomes the mean of those up to [`SMOOTH_S`] either way, the near ones
    /// counting most. Its ends stay, and so does a straight line. What is silent stays silent.
    pub fn smooth(&mut self, lane: Lane) -> Result<(), String> {
        let line = self.line(lane).unwrap_or_default().to_vec();
        let last = line.len().saturating_sub(1);
        let reach = ((SMOOTH_S / self.frame_s).round() as usize).max(1);
        // One that goes round has no ends: its last value is its first.
        let round = self.repeats && last > 1 && line[0] == line[last];
        let mean = |i: usize| {
            // As far either way as there is, so that a slope is not pulled to one side.
            let reach = if round { reach.min((last - 1) / 2) } else { reach.min(i).min(last - i) };
            let near = |k: isize| if round { line[(i as isize + k).rem_euclid(last as isize) as usize] } else { line[(i as isize + k) as usize] };
            let weight = |k: isize| (reach + 1 - k.unsigned_abs()) as f64;
            let all = -(reach as isize)..=reach as isize;
            all.clone().map(|k| near(k) * weight(k)).sum::<f64>() / all.map(weight).sum::<f64>()
        };
        self.each(lane, |i, v| if lane == Lane::Accent && v <= SILENT_DB { SILENT_DB } else { mean(i) })
    }

    /// Hold its length where it is: with no line in it, its last strike says where it ends.
    fn hold_its_length(&mut self) {
        if [Lane::Accent, Lane::Brightness, Lane::Pitch].iter().all(|&l| self.line(l).is_none()) {
            self.length_s = Some(self.seconds());
        }
    }

    /// Strike it at `at_s` too. Gives the new strike's place among them.
    pub fn add_strike(&mut self, at_s: f64) -> Result<usize, String> {
        let long = self.seconds();
        if outside(at_s, [0.0, long]) {
            return Err(format!("{at_s:.2} s is outside the movement, which lasts {long:.2} s"));
        }
        let at = rounded(at_s, STRIKE_STEP_S).min(long);
        if self.lanes.strikes.len() >= MAX_STRIKES {
            return Err(format!("it has {MAX_STRIKES} strikes, the most there can be"));
        }
        // A hair under, so that one just as far away as they may stand is let in.
        if let Some(near) = self.lanes.strikes.iter().find(|&&t| (t - at).abs() < STRIKES_APART_S - STRIKE_STEP_S / 2.0) {
            return Err(format!("there is a strike at {near:.2} s already, and two stand at least {STRIKES_APART_S} s apart"));
        }
        self.hold_its_length();
        let i = self.lanes.strikes.partition_point(|&t| t < at);
        self.lanes.strikes.insert(i, at);
        Ok(i)
    }

    /// Move strike `i` toward `to_s`. It stops short of its neighbours and at both ends. Gives where it
    /// stands then, s.
    pub fn move_strike(&mut self, i: usize, to_s: f64) -> Result<f64, String> {
        let s = &self.lanes.strikes;
        let Some(&now) = s.get(i).filter(|_| to_s.is_finite()) else { return Err(format!("it has no strike {}", i + 1)) };
        // Two that stand closer already are not pushed apart.
        let low = i.checked_sub(1).map_or(0.0, |k| s[k] + STRIKES_APART_S).min(now);
        let high = s.get(i + 1).map_or(self.seconds(), |next| next - STRIKES_APART_S).max(now);
        let to = rounded(to_s, STRIKE_STEP_S).clamp(low, high);
        // Off the binary dust of the sums above.
        let to = if to == now { now } else { rounded(to, 1e-4) };
        self.hold_its_length();
        self.lanes.strikes[i] = to;
        Ok(to)
    }

    /// Take strike `i` out.
    pub fn take_out_strike(&mut self, i: usize) -> Result<(), String> {
        if i >= self.lanes.strikes.len() {
            return Err(format!("it has no strike {}", i + 1));
        }
        if self.lanes.strikes.len() == 1 && self.has() == [Lane::Rhythm] {
            return Err(format!("{} has only this one strike, and nothing would be left of it", self.name));
        }
        self.hold_its_length();
        self.lanes.strikes.remove(i);
        Ok(())
    }
}

/// A movement being changed: as it was opened, as it stands, and the way back.
#[derive(Debug, Clone)]
pub struct Draft {
    opened: Arc<Expression>,
    now: Expression,
    back: Vec<Expression>,
    on: Vec<Expression>,
    /// How it stood when the mouse went down.
    held: Option<Expression>,
}

impl Draft {
    pub fn new(opened: Arc<Expression>) -> Self {
        Self { now: Expression::clone(&opened), opened, back: Vec::new(), on: Vec::new(), held: None }
    }

    pub fn opened(&self) -> &Expression {
        &self.opened
    }

    pub fn now(&self) -> &Expression {
        &self.now
    }

    pub fn changed(&self) -> bool {
        self.now != *self.opened
    }

    /// Make one change. It is one step back. While the mouse is down it takes the place of the one
    /// before it and is made of how it stood when the mouse went down, so a hand that comes back leaves
    /// what was there. One that is refused changes nothing.
    pub fn change<T>(&mut self, by: impl FnOnce(&mut Expression) -> Result<T, String>) -> Result<T, String> {
        let mut to = self.held.as_ref().unwrap_or(&self.now).clone();
        let made = by(&mut to)?;
        to.check()?;
        if to != self.now {
            let was = std::mem::replace(&mut self.now, to);
            if self.held.is_none() {
                self.step(was);
            }
        }
        Ok(made)
    }

    fn step(&mut self, was: Expression) {
        self.back.push(was);
        if self.back.len() > STEPS_BACK {
            self.back.remove(0);
        }
        self.on.clear();
    }

    /// The mouse went down: what it does until [`Self::let_go`] is one change.
    pub fn take_hold(&mut self) {
        self.held.get_or_insert_with(|| self.now.clone());
    }

    /// The mouse came up. Whether anything changed since it went down.
    pub fn let_go(&mut self) -> bool {
        let Some(was) = self.held.take().filter(|was| *was != self.now) else { return false };
        self.step(was);
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.on.is_empty()
    }

    /// One step back. False when there is none.
    pub fn undo(&mut self) -> bool {
        self.let_go();
        let Some(was) = self.back.pop() else { return false };
        self.on.push(std::mem::replace(&mut self.now, was));
        true
    }

    /// One step on again. False when there is none.
    pub fn redo(&mut self) -> bool {
        self.let_go();
        let Some(next) = self.on.pop() else { return false };
        self.back.push(std::mem::replace(&mut self.now, next));
        true
    }

    /// It as it stands, to be kept under `name`.
    pub fn named(&self, name: &str) -> Expression {
        Expression { name: name.to_owned(), made_from: format!("{}, changed by hand", self.opened.name), ..self.now.clone() }
    }
}

#[cfg(test)]
mod tests;
