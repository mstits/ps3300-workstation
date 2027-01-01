//! What a figure shows of its record, so that it can be read from a stool.
//!
//! A record is one tick's, and speech has gaps of 10 to 150 ms in every word: a mark drawn straight
//! from it blinks several times a second, and a name that lights for 20 ms says nothing. So between
//! the record and the page each mark has a hold, and the same one on every figure:
//!
//! - a lamp, ROBOT's line and the white of a bar stay [`HOLDS`] after the last tick that had them. A lamp
//!   and the line then fade over [`FADES`];
//! - a word or a chord is shown once it has [`LASTED`], and goes the same time after it ended as the
//!   bar's white does;
//! - the bars and lamps of the three dials, and the length of CHIRP's bar, come to their places over
//!   [`DIAL_S`], and those of SING over [`WHEEL_S`]. Bar and lamp have one time, so the gap between
//!   them stays one tick's;
//! - VOICE's bar stands still while its panel is silent.
//!
//! None of it reaches the synth, the record or the words beside the figure that name a value. What is
//! held here is each mark's own last place, and no trail: those are the records'.

use std::time::{Duration, Instant};

use super::super::figures::{RobotLook, ChirpLook, Heard, Line, Look, MatchLook, Notes, SingLook, TalkboxLook, VocoderLook, VoiceLook, WeirdLook};

/// How long a mark stays after the last tick that had it, and how long its light then takes to go.
/// Design choices, held against recorded speech and singing.
pub(super) const HOLDS: Duration = Duration::from_millis(200);
const FADES: Duration = Duration::from_millis(120);
/// How long a chord or a word must be the one before it is shown.
const LASTED: Duration = Duration::from_millis(80);
/// The time constants a dial's marks and a wheel's come to their places with, seconds.
const DIAL_S: f32 = 0.08;
const WHEEL_S: f32 = 0.03;

/// The marks of one figure as they stand on the page.
#[derive(Debug, Clone, Default)]
pub(super) struct Calm {
    last: Option<(Look, Instant)>,
    /// When a tick last had each lamp, each white bar, the line, and any word or chord.
    lamps: [Option<Instant>; 3],
    sounds: [Option<Instant>; 3],
    line: Option<Instant>,
    named: Option<Instant>,
    /// The word or chord that would take the place of the one shown, a bit a note, and since when.
    next: Option<(u16, Instant)>,
}

/// How far gone a mark is whose last tick was at `at`: 0 while it holds, `None` once it is out.
fn gone(at: &mut Option<Instant>, on: bool, now: Instant) -> Option<f32> {
    if on {
        *at = Some(now);
    }
    let over = now.saturating_duration_since((*at)?).saturating_sub(HOLDS);
    (over < FADES).then(|| over.as_secs_f32() / FADES.as_secs_f32())
}

fn holds(at: &mut Option<Instant>, on: bool, now: Instant) -> bool {
    gone(at, on, now) == Some(0.0)
}

/// On the way from `was` to `to`, `left` of it still to go. It arrives: within `near` it is there.
fn toward(was: f32, to: f32, left: f32, near: f32) -> f32 {
    let at = to + (was - to) * left;
    if (at - to).abs() < near { to } else { at }
}

/// The same round a wheel of 360 degrees, the shorter way.
fn round(was: f32, to: f32, left: f32) -> f32 {
    toward(to + (was - to + 180.0).rem_euclid(360.0) - 180.0, to, left, 0.1)
}

/// The same for frequencies, by ratio.
fn by_ratio(was: f32, to: f32, left: f32) -> f32 {
    if was > 0.0 && to > 0.0 { toward((was / to).ln(), 0.0, left, 1e-3).exp() * to } else { to }
}

/// A mark's place: on its way while the tick has one, where it was while it only holds, and none once
/// it is out.
fn place<T: Copy>(was: Option<T>, now: Option<T>, stays: bool, way: impl Fn(T, T) -> T) -> Option<T> {
    match (was, now) {
        (Some(was), Some(now)) => Some(way(was, now)),
        (None, now @ Some(_)) => now,
        (was, None) => was.filter(|_| stays),
    }
}

fn each(was: [f32; 3], now: [f32; 3], way: impl Fn(f32, f32) -> f32) -> [f32; 3] {
    std::array::from_fn(|i| way(was[i], now[i]))
}

fn bits(notes: &Notes) -> u16 {
    notes.iter().enumerate().map(|(i, on)| u16::from(*on) << i).sum()
}

impl Calm {
    /// The page shows no record: whatever stood there is over.
    pub fn over(&mut self) {
        *self = Self::default();
    }

    /// `look`, the newest tick's, as it is shown at `now`. The first one is shown as it is. `linked`:
    /// a synth is connected; with none nothing sounds, whatever the run would play.
    pub fn show(&mut self, look: Look, linked: bool, now: Instant) -> Look {
        let same = |(was, _): &(Look, Instant)| std::mem::discriminant(was) == std::mem::discriminant(&look);
        if !self.last.as_ref().is_some_and(same) {
            self.over();
        }
        let before = self.last.take();
        let look = if linked { look } else { unplugged(look, before.as_ref().map(|(was, _)| was)) };
        let (was, dt) = match before {
            Some((was, at)) => (was, now.saturating_duration_since(at).as_secs_f32()),
            None => (look.clone(), 0.0),
        };
        let shown = self.settle(was, look, dt, now);
        self.last = Some((shown.clone(), now));
        shown
    }

    /// The word or chord shown, `was` until `new` has lasted, and for a while after it ended.
    fn name(&mut self, was: u16, new: u16, now: Instant) -> u16 {
        let stays = holds(&mut self.named, new != 0, now);
        if new == was {
            self.next = None;
            return was;
        }
        if new == 0 {
            self.next = None;
            return if stays { was } else { 0 };
        }
        let since = self.next.filter(|(next, _)| *next == new).map_or(now, |(_, at)| at);
        if now.saturating_duration_since(since) < LASTED {
            self.next = Some((new, since));
            return was;
        }
        self.next = None;
        new
    }

    fn chord(&mut self, was: &Notes, new: &Notes, now: Instant) -> Notes {
        let shown = self.name(bits(was), bits(new), now);
        std::array::from_fn(|i| shown >> i & 1 == 1)
    }

    fn lamp(&mut self, was: Option<Heard>, new: Option<Heard>, now: Instant, way: impl Fn(f32, f32) -> f32) -> Option<Heard> {
        let gone = gone(&mut self.lamps[0], new.is_some(), now);
        match (was, new) {
            (Some(was), Some(new)) => Some(Heard { at: way(was.at, new.at), ..new }),
            (None, new) => new,
            (Some(was), None) => Some(Heard { gone: gone?, trail: Vec::new(), ..was }),
        }
    }

    /// The three lamps of a row of dials, and how far gone each is.
    fn row(&mut self, was: [Option<f32>; 3], new: [Option<f32>; 3], now: Instant, way: impl Fn(f32, f32) -> f32) -> ([Option<f32>; 3], [f32; 3]) {
        let gone: [Option<f32>; 3] = std::array::from_fn(|i| gone(&mut self.lamps[i], new[i].is_some(), now));
        (std::array::from_fn(|i| place(was[i], new[i], gone[i].is_some(), &way)), gone.map(|g| g.unwrap_or(0.0)))
    }

    fn settle(&mut self, was: Look, new: Look, dt: f32, now: Instant) -> Look {
        let (dial, wheel) = ((-dt / DIAL_S).exp(), (-dt / WHEEL_S).exp());
        match (was, new) {
            (Look::Sing(was), Look::Sing(new)) => Look::Sing(SingLook {
                turn: new.turn.map(|to| was.turn.map_or(to, |from| round(from, to, wheel))),
                sounds: holds(&mut self.sounds[0], new.sounds, now),
                chosen: self.chord(&was.chosen, &new.chosen, now),
                voice: self.lamp(was.voice, new.voice, now, |from, to| round(from, to, wheel)),
                ..new
            }),
            (Look::Robot(was), Look::Robot(new)) => {
                let gone = gone(&mut self.line, new.line.is_some(), now);
                Look::Robot(RobotLook {
                    sounds: holds(&mut self.sounds[0], new.sounds, now),
                    chosen: self.chord(&was.chosen, &new.chosen, now),
                    line: new.line.or_else(|| Some(Line { gone: gone?, ..was.line? })),
                    voice: self.lamp(was.voice, new.voice, now, |_, to| to),
                    ..new
                })
            }
            (Look::Chirp(was), Look::Chirp(new)) => {
                let sounds = holds(&mut self.sounds[0], new.sounds, now);
                Look::Chirp(ChirpLook {
                    sounds,
                    // A rest between two syllables shuts the volume: the line keeps its length.
                    level: if new.sounds { toward(was.level, new.level, dial, 0.005) } else { was.level },
                    swing: if sounds && !new.sounds { was.swing } else { new.swing },
                    voice: self.lamp(was.voice, new.voice, now, |_, to| to),
                    ..new
                })
            }
            (Look::Vocoder(was), Look::Vocoder(new)) => {
                let sounds = holds(&mut self.sounds[0], new.sounds, now);
                Look::Vocoder(VocoderLook {
                    sounds,
                    out: if sounds && !new.sounds { was.out } else { new.out },
                    voice: self.lamp(was.voice, new.voice, now, |_, to| to),
                    ..new
                })
            }
            (Look::Talkbox(was), Look::Talkbox(new)) => {
                let way = |from, to| by_ratio(from, to, dial);
                let sounds = holds(&mut self.sounds[0], new.sounds, now);
                let word = |w: Option<usize>| w.map_or(0, |w| 1 << w);
                let named = self.name(word(was.word), word(new.word), now);
                let (heard, gone) = self.row(was.heard, new.heard, now, way);
                Look::Talkbox(TalkboxLook {
                    // With no panel sounding the record has all of them, which is another place.
                    sent: if sounds && !new.sounds { was.sent } else { place(was.sent, new.sent, false, |from, to| each(from, to, way)) },
                    heard,
                    gone,
                    sounds,
                    word: (named != 0).then(|| named.trailing_zeros() as usize),
                })
            }
            (Look::Voice(was), Look::Voice(new)) => {
                let way = |from, to| toward(from, to, dial, 1e-3);
                let (heard, gone) = self.row(was.heard, new.heard, now, way);
                Look::Voice(VoiceLook {
                    sent: place(was.sent, new.sent, false, |from, to| std::array::from_fn(|i| if new.sounds[i] { way(from[i], to[i]) } else { from[i] })),
                    heard,
                    gone,
                    sounds: std::array::from_fn(|i| holds(&mut self.sounds[i], new.sounds[i], now)),
                })
            }
            (Look::Match(was), Look::Match(new)) => {
                let way = |from: [f32; 3], to| each(from, to, |from, to| toward(from, to, dial, 0.02));
                let gone = gone(&mut self.lamps[0], new.voice.is_some(), now);
                Look::Match(MatchLook {
                    synth: place(was.synth, new.synth, holds(&mut self.sounds[1], new.synth.is_some(), now), way),
                    voice: place(was.voice, new.voice, gone.is_some(), way),
                    gone: gone.unwrap_or(0.0),
                    sounds: holds(&mut self.sounds[0], new.sounds, now),
                    resonators: new.resonators,
                })
            }
            (_, new) => new,
        }
    }
}

/// `look` with no synth to play it: nothing sounds or is chosen, and the bars stand where they stood
/// when it went, or nowhere if it was never there. The voice is still heard. VOCODER's bar is measured
/// on the sound that comes in, so it says so by itself.
fn unplugged(look: Look, was: Option<&Look>) -> Look {
    match (look, was) {
        (Look::Sing(l), was) => {
            let turn = if let Some(Look::Sing(was)) = was { was.turn } else { None };
            Look::Sing(SingLook { turn, sounds: false, chosen: Notes::default(), bracket: None, ..l })
        }
        (Look::Robot(l), was) => {
            let note = if let Some(Look::Robot(was)) = was { was.note } else { None };
            Look::Robot(RobotLook { note, sounds: false, chosen: Notes::default(), bracket: None, line: None, ..l })
        }
        (Look::Chirp(l), was) => {
            let note = if let Some(Look::Chirp(was)) = was { was.note } else { None };
            Look::Chirp(ChirpLook { note, sounds: false, swing: 0.0, path: Vec::new(), bracket: None, ..l })
        }
        (Look::Talkbox(l), was) => {
            let sent = if let Some(Look::Talkbox(was)) = was { was.sent } else { None };
            Look::Talkbox(TalkboxLook { sent, sounds: false, word: None, ..l })
        }
        (Look::Voice(l), was) => {
            let sent = if let Some(Look::Voice(was)) = was { was.sent } else { None };
            Look::Voice(VoiceLook { sent, sounds: [false; 3], ..l })
        }
        (Look::Match(l), was) => {
            let (synth, resonators) = if let Some(Look::Match(was)) = was { (was.synth, was.resonators) } else { (None, None) };
            Look::Match(MatchLook { synth, resonators, sounds: false, ..l })
        }
        (Look::Weird(_), was) => {
            let knobs = if let Some(Look::Weird(was)) = was { was.knobs.clone() } else { Default::default() };
            Look::Weird(WeirdLook { knobs, ..Default::default() })
        }
        (look @ Look::Vocoder(_), _) => look,
    }
}
