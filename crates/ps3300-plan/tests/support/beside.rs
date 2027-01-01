//! One plan of a clip beside another, frame by frame: how far the controls, the costs and the sounds
//! the laws predict lie apart.

#![allow(dead_code)]

use ps3300_plan::analysis::Class;
use ps3300_plan::laws::{CENTER, LEFT, Laws};
use ps3300_plan::plan::{Plan, VoicedFit};

use crate::support::differing;

/// How far a knob and a level may lie from the other plan's to count as the same.
pub const KNOB_BAR: f64 = 0.02;
pub const LEVEL_BAR: f64 = 0.5;
/// What is compared frame by frame. A level is a panel's mixer level with the plan's common gain in it,
/// or before that gain. "Breath" is CENTER's noise. LEFT's three resonators follow one law, so they are
/// laid side by side by height: two that changed numbers make the same sound. [`Beside::as_numbered`]
/// counts them by number.
pub const CONTROLS: [&str; 22] = [
    "LEFT lowest",
    "LEFT middle",
    "LEFT highest",
    "LEFT cutoff",
    "CENTER 1",
    "CENTER 2",
    "CENTER 3",
    "CENTER cutoff",
    "RIGHT 1",
    "RIGHT 2",
    "RIGHT 3",
    "breath 1",
    "breath 2",
    "breath 3",
    "LEFT dB",
    "CENTER dB",
    "RIGHT dB",
    "breath dB",
    "LEFT dB, no gain",
    "CENTER dB, no gain",
    "RIGHT dB, no gain",
    "breath dB, no gain",
];
/// How many of [`CONTROLS`] are as they are played, with the common gain in.
pub const PLAYED: usize = 18;
/// The first level among them. Everything before it is a knob.
const LEVELS: usize = 14;
/// A place where two plans differ goes on over this many frames that hold every bar.
const BRIDGE: usize = 2;

/// How many frames a control was read in, and in how many it is within its bar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tally {
    pub frames: usize,
    pub within: usize,
}

impl Tally {
    fn count(&mut self, within: bool) {
        self.frames += 1;
        self.within += usize::from(within);
    }

    pub fn share(&self) -> f64 {
        if self.frames == 0 { 1.0 } else { self.within as f64 / self.frames as f64 }
    }

    pub fn merge(&mut self, other: &Tally) {
        self.frames += other.frames;
        self.within += other.within;
    }
}

/// How far apart levels lie: their summed squares, dB, and how many there are.
#[derive(Clone, Copy, Debug, Default)]
pub struct Gap {
    squares: f64,
    count: usize,
}

impl Gap {
    /// Add two rows where the second is within 30 dB of its highest.
    fn add(&mut self, ours: &[f64], theirs: &[f64]) {
        let highest = theirs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        for (a, b) in ours.iter().zip(theirs).filter(|(_, b)| **b > highest - 30.0) {
            // A partial that one plan leaves out counts as 30 dB off, not as 200.
            self.squares += (a - b).abs().min(30.0).powi(2);
            self.count += 1;
        }
    }

    pub fn merge(&mut self, other: &Gap) {
        self.squares += other.squares;
        self.count += other.count;
    }

    pub fn rms(&self) -> f64 {
        (self.squares / self.count.max(1) as f64).sqrt()
    }
}

/// How far one cost is over another, percent.
pub fn over(cost: [f64; 2]) -> f64 {
    if cost[1] == 0.0 { 0.0 } else { 100.0 * (cost[0] / cost[1] - 1.0) }
}

/// A stretch in which two plans of a clip are not the same by the bars. A level counts as it is before
/// the common gain, which is one figure for the whole clip.
#[derive(Clone, Debug, Default)]
pub struct Place {
    /// Its first frame and the one after its last.
    pub from: usize,
    pub to: usize,
    /// How many of its frames miss a bar.
    pub frames: usize,
    pub what: Vec<Off>,
    /// How far apart the laws put the two sounds in it, before the common gain.
    pub voice_gap: Gap,
    pub noise_gap: Gap,
}

/// One thing that differs in a place, in how many of its frames, and by how much at most. A note or a
/// noise is another one or it is not: its size is 0.
#[derive(Clone, Copy, Debug)]
pub struct Off {
    pub what: &'static str,
    pub frames: usize,
    pub most: f64,
}

/// What one frame adds to the tallies and the places.
#[derive(Default)]
struct Frame {
    /// The controls past their bars, as places in [`CONTROLS`], and by how much each is off.
    past: Vec<(usize, f64)>,
    /// What is another one in it: a class, a note, a noise.
    other: Vec<&'static str>,
    /// Something sounds in it, in either plan.
    sounds: bool,
    /// A noise is there in one plan only, so its controls have nothing to be laid beside.
    alone: bool,
    voice_gap: Gap,
    noise_gap: Gap,
}

/// A plan beside another of the same clip.
#[derive(Clone, Debug, Default)]
pub struct Beside {
    pub frames: usize,
    /// Frames with another class, another voiced key, another key for CENTER's noise, another noise on
    /// RIGHT, another way through or past its resonators, and noise on a panel in only one plan.
    pub classes: usize,
    pub keys: usize,
    pub breath_keys: usize,
    pub kinds: usize,
    pub shapes: usize,
    pub noise_on: usize,
    pub tallies: [Tally; CONTROLS.len()],
    /// LEFT's RESONATOR 1, 2 and 3 as they are numbered on the panel.
    pub as_numbered: [Tally; 3],
    /// Of the frames with a sound in either plan, those where every knob is within its bar, and those
    /// where every level is: as played, and before the common gain.
    pub every_knob: Tally,
    pub every_level: [Tally; 2],
    /// Everywhere the two are not the same by the bars, in the clip's order.
    pub places: Vec<Place>,
    /// Half the voiced fits' summed squares, and the noise fit's squared error added up over the
    /// frames: this plan's and the other's.
    pub voice_cost: [f64; 2],
    pub noise_cost: [f64; 2],
    /// How far this plan's common gain is over the other's, dB.
    pub gain_db: f64,
    /// How far apart the two sounds are predicted to lie before the common gain: the voice's
    /// harmonics and the noise's bands.
    pub voice_gap: Gap,
    pub noise_gap: Gap,
}

fn sorted(knobs: &[f64]) -> [f64; 3] {
    let mut three = [knobs[0], knobs[1], knobs[2]];
    three.sort_by(f64::total_cmp);
    three
}

/// Both panels' harmonics in a frame, dB. They run free of each other, so they add in power.
fn together(fit: &VoicedFit, i: usize) -> Vec<f64> {
    let both = fit.center_partials_db.row(i).iter().zip(fit.left_partials_db.row(i));
    both.map(|(center, left)| 10.0 * (10f64.powf(center / 10.0) + 10f64.powf(left / 10.0)).log10()).collect()
}

impl Beside {
    pub fn of(laws: &Laws, ours: &Plan, theirs: &Plan) -> Beside {
        let (n, m) = (&ours.noise, &theirs.noise);
        let squares = |plan: &Plan| plan.noise.error_db.iter().filter(|error| !error.is_nan()).map(|error| error * error).sum::<f64>();
        let mut out = Beside {
            frames: theirs.frames,
            classes: differing(&ours.classes, &theirs.classes),
            keys: differing(&ours.voiced.keys, &theirs.voiced.keys),
            breath_keys: differing(&n.center_key, &m.center_key),
            kinds: differing(&n.kind, &m.kind),
            shapes: differing(&n.shape, &m.shape),
            noise_on: differing(&n.right_on, &m.right_on) + differing(&n.center_on, &m.center_on),
            voice_cost: [ours.voiced.costs.iter().sum(), theirs.voiced.costs.iter().sum()],
            noise_cost: [squares(ours), squares(theirs)],
            gain_db: ours.gain_db - theirs.gain_db,
            ..Beside::default()
        };
        for i in 0..ours.frames.min(theirs.frames) {
            let mut frame = Frame::default();
            let voiced = [ours, theirs].map(|plan| plan.classes[i] == Class::Voiced);
            if voiced == [true; 2] {
                out.voiced_frame(laws, &ours.voiced, &theirs.voiced, i, &mut frame);
            }
            if n.right_on[i] && m.right_on[i] {
                for band in 0..3 {
                    // A noise past the resonators has no knobs.
                    let (a, b) = (n.right_knobs.row(i)[band], m.right_knobs.row(i)[band]);
                    if !(a.is_nan() && b.is_nan()) {
                        let gap = if a.is_nan() || b.is_nan() { f64::INFINITY } else { (a - b).abs() };
                        out.read(8 + band, gap, &mut frame);
                    }
                }
                out.level(2, n.right_level_db[i] - m.right_level_db[i], &mut frame);
                out.noise_gap.add(n.model_db.row(i), m.model_db.row(i));
            }
            if n.center_on[i] && m.center_on[i] {
                for band in 0..3 {
                    out.read(11 + band, (n.center_knobs.row(i)[band] - m.center_knobs.row(i)[band]).abs(), &mut frame);
                }
                out.level(3, n.center_level_db[i] - m.center_level_db[i], &mut frame);
            }
            let noisy = [n, m].map(|noise| noise.right_on[i] || noise.center_on[i]);
            if noisy.contains(&true) {
                frame.noise_gap.add(n.model_db.row(i), m.model_db.row(i));
            }
            frame.sounds = voiced.contains(&true) || noisy.contains(&true);
            frame.alone = n.right_on[i] != m.right_on[i] || n.center_on[i] != m.center_on[i];
            for (differs, what) in [
                (ours.classes[i] != theirs.classes[i], "class"),
                (ours.voiced.keys[i] != theirs.voiced.keys[i], "the voice's key"),
                (n.center_key[i] != m.center_key[i], "the breath's key"),
                (n.kind[i] != m.kind[i], "RIGHT's noise"),
                (n.shape[i] != m.shape[i], "through or past RIGHT's bands"),
                (frame.alone, "a noise in one plan only"),
            ] {
                if differs {
                    frame.other.push(what);
                }
            }
            out.close(i, &frame);
        }
        out
    }

    /// Read one control in a frame.
    fn read(&mut self, control: usize, gap: f64, frame: &mut Frame) {
        // A gap that is no number is not within its bar.
        let within = gap <= if control < LEVELS { KNOB_BAR } else { LEVEL_BAR };
        self.tallies[control].count(within);
        if !within {
            frame.past.push((control, gap));
        }
    }

    fn level(&mut self, of: usize, gap: f64, frame: &mut Frame) {
        self.read(LEVELS + of, (gap + self.gain_db).abs(), frame);
        self.read(PLAYED + of, gap.abs(), frame);
    }

    /// Count a frame as a whole, and put it into the place it belongs to when it misses a bar.
    fn close(&mut self, i: usize, frame: &Frame) {
        if frame.sounds {
            let holds = |controls: std::ops::Range<usize>| !frame.alone && !frame.past.iter().any(|(control, _)| controls.contains(control));
            self.every_knob.count(holds(0..LEVELS));
            self.every_level[0].count(holds(LEVELS..PLAYED));
            self.every_level[1].count(holds(PLAYED..CONTROLS.len()));
        }
        let past = frame.past.iter().filter(|(control, _)| !(LEVELS..PLAYED).contains(control));
        let past = past.map(|&(control, gap)| (CONTROLS[control].trim_end_matches(", no gain"), gap));
        let off: Vec<(&'static str, f64)> = frame.other.iter().map(|&what| (what, 0.0)).chain(past).collect();
        if off.is_empty() {
            return;
        }
        let place = match self.places.last_mut().filter(|place| i <= place.to + BRIDGE) {
            Some(place) => place,
            None => {
                self.places.push(Place { from: i, to: i, ..Place::default() });
                self.places.last_mut().expect("just pushed")
            }
        };
        place.to = i + 1;
        place.frames += 1;
        place.voice_gap.merge(&frame.voice_gap);
        place.noise_gap.merge(&frame.noise_gap);
        for (what, gap) in off {
            match place.what.iter_mut().find(|known| known.what == what) {
                Some(known) => {
                    known.frames += 1;
                    known.most = known.most.max(gap);
                }
                None => place.what.push(Off { what, frames: 1, most: gap }),
            }
        }
    }

    fn voiced_frame(&mut self, laws: &Laws, a: &VoicedFit, b: &VoicedFit, i: usize, frame: &mut Frame) {
        // LEFT's three bands follow one law, so which band is which is no difference in sound.
        let (left, other_left) = (sorted(a.left_knobs(i)), sorted(b.left_knobs(i)));
        for band in 0..3 {
            self.as_numbered[band].count((a.left_knobs(i)[band] - b.left_knobs(i)[band]).abs() <= KNOB_BAR);
            self.read(band, (left[band] - other_left[band]).abs(), frame);
            self.read(4 + band, (a.center_knobs(i)[band] - b.center_knobs(i)[band]).abs(), frame);
        }
        let cutoff = |panel: u8, hz: f64, key: u8| laws.cutoff_knob(panel, hz, f64::from(key));
        let left = cutoff(LEFT, a.left_corner_hz(i), a.keys[i]) - cutoff(LEFT, b.left_corner_hz(i), b.keys[i]);
        let center = cutoff(CENTER, a.center_corner_hz(i), a.keys[i]) - cutoff(CENTER, b.center_corner_hz(i), b.keys[i]);
        self.read(3, left.abs(), frame);
        self.read(7, center.abs(), frame);
        self.level(0, a.left_level_db(i) - b.left_level_db(i), frame);
        self.level(1, a.center_level_db(i) - b.center_level_db(i), frame);
        frame.voice_gap.add(&together(a, i), &together(b, i));
        self.voice_gap.merge(&frame.voice_gap);
    }

    /// The played controls that are within their bar in under `share` of their frames.
    pub fn under(&self, share: f64) -> Vec<String> {
        let played = self.tallies[..PLAYED].iter().zip(CONTROLS);
        played.filter(|(tally, _)| tally.share() < share).map(|(tally, name)| format!("{name} {:.0}%", 100.0 * tally.share())).collect()
    }
}
