//! Where Stage's figures get their values: the record of the mode that runs, read once a frame.
//!
//! There are three records. The policy run's ticks (`ps3300_midi::run_ticks`) feed SING, ROBOT, TALKBOX,
//! VOICE, CHIRP and WEIRD, and the dials ENERGY, JAW, MOUTH and KEYS. The vocoder and Match keep one
//! of their own. The loop's figure needs none: it is drawn from `LoopStatus`.
//!
//! # What a mark says
//!
//! Every mark of a figure comes from the newest record alone, so the synth's bar and the voice's lamp
//! are one tick's. What is named for the synth is what was sent to it or what it holds, never what a
//! rule wanted; none of it is a hearing of the synth. MATCH's bars are what the model of the panels
//! gives for the settings that were sent. VOCODER's bar is measured on the sound it makes. The lit
//! ticks and the lamp's trail come from the records just before the newest. The page keeps none but what
//! CHIRP has sung in the last two seconds ([`SUNG_S`]), which goes with the run and with the watch.
//! A value a record does not have is not drawn, but for the moment a mark stays after the last tick
//! that had it, so that it can be read ([`calm`]). [`Reading::look`] is the record as it is, and
//! [`Live::settled`] what the page draws of it.
//!
//! A run goes on without a synth and its record with it, so whether one is connected is not in the
//! record: the page says so with each frame, and with none nothing sounds and nothing is chosen.
//!
//! # When a record is written
//!
//! Only while a [`Watch`] is held, and the page holds one only while it shows something that reads it.
//! It is let go when the view, the mode or SET UP no longer shows it, when Stage is left
//! ([`Live::close`]), and when the page has not been drawn for [`UNSEEN`], which is how a hidden or
//! covered window looks from here ([`Live::close_unseen`]). Dropping the app drops it. A run that ends
//! needs nothing: its record then reads as nothing, and the next run's is read through the same watch.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ps3300_audio::AudioHub;
use ps3300_audio::look::{LookWatch, STALE_AFTER};
use ps3300_audio::vocoder;
use ps3300_core::run_tick::{self, Figure};
use ps3300_core::voice_match;
use ps3300_mcp::Ps3300McpServer;
use ps3300_midi::Engine;
use ps3300_midi::run_ticks::RunWatch;

use super::figures::{RobotLook, ChirpLook, Heard, Line, Look, MatchLook, SingLook, TalkboxLook, VOCODER_FLOOR_DB, VocoderLook, VoiceLook, WeirdLook};
use super::stage_switch::StageMode;

mod calm;

/// The page is out of sight once it has not been drawn for this long. At rest it is drawn ten times a
/// second.
pub(super) const UNSEEN: Duration = Duration::from_secs(2);
/// How far back CHIRP's face shows what it has sung, seconds.
pub(super) const SUNG_S: f32 = 2.0;
/// Two ticks further apart than this had others between them that no frame read.
const UNSEEN_TICKS_S: f64 = 0.1;
/// How long after the last move of a mark the page keeps its full rate, so it does not change between
/// two steps of a knob.
const STILL_AFTER: Duration = Duration::from_millis(250);
/// HEARD lights once the voice has stood over the gate this long, and goes out once it has been
/// [`HEARD_UNDER_DB`] under it for [`HEARD_STAYS`]. A click, or the first moment of another note of the
/// synth before it is out of the microphone, is over sooner than a syllable is. A voice at the gate
/// itself crosses it many times a second, and speech stops between two words. The bar beside it shows
/// the voice as it is.
const HEARD_AFTER: Duration = Duration::from_millis(150);
const HEARD_UNDER_DB: f32 = 3.0;
const HEARD_STAYS: Duration = Duration::from_secs(1);
/// How far back the lamp's trail shows the voice, seconds, newest first: 0.45 s is where it has
/// cooled.
const TRAIL_S: [f32; 3] = [0.11, 0.22, 0.33];
const COLD_S: f32 = 0.45;

/// The record a mode's figure reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Run,
    Vocoder,
    Match,
}

impl Source {
    /// The record of `lit`, or of a policy that is none of the switch's modes: one of an agent's may
    /// be drawn as CHIRP.
    pub fn of(lit: StageMode, runs: bool) -> Option<Self> {
        match lit {
            StageMode::Vocoder => Some(Self::Vocoder),
            StageMode::Match => Some(Self::Match),
            StageMode::Off if !runs => None,
            _ => Some(Self::Run),
        }
    }
}

/// A record held open.
enum Watch {
    Run(RunWatch),
    Vocoder(LookWatch<vocoder::VocoderLook>),
    Match(LookWatch<voice_match::MatchLook>),
}

impl Watch {
    fn source(&self) -> Source {
        match self {
            Self::Run(_) => Source::Run,
            Self::Vocoder(_) => Source::Vocoder,
            Self::Match(_) => Source::Match,
        }
    }

    /// The record, and for a run its newest tick's time since the run began and how long ago that was,
    /// seconds.
    fn read(&self) -> Option<(Reading, (f64, f32))> {
        match self {
            // A runner stuck in a tick leaves its last record standing.
            Self::Run(w) => {
                let view = w.read().filter(|v| v.age_s < STALE_AFTER.as_secs_f32())?;
                Some((Reading::Run(view.back().map(|(age, f)| (age, *f)).collect()), (view.now().time_s, view.age_s)))
            }
            Self::Vocoder(w) => w.read().map(|l| (Reading::Vocoder(l), (0.0, 0.0))),
            Self::Match(w) => w.read().map(|l| (Reading::Match(l), (0.0, 0.0))),
        }
    }
}

/// What CHIRP has sung lately, kept from one frame to the next: a run's own record goes back
/// `run_ticks::TRAIL_S` alone.
#[derive(Default)]
struct Sung {
    /// Each tick's time in its run and the note that sounded, none in a rest. The newest is last.
    ticks: VecDeque<(f64, Option<f32>)>,
    /// The same as the page draws it: how long ago, newest first.
    shown: Vec<(f32, Option<f32>)>,
}

impl Sung {
    fn over(&mut self) {
        self.ticks.clear();
        self.shown.clear();
    }

    /// Take what is new in `reading`, whose newest tick was at `newest_s` of its run, `age_s` ago.
    fn hear(&mut self, reading: Option<&Reading>, newest_s: f64, age_s: f32) {
        let Some(Reading::Run(ticks)) = reading else { return self.over() };
        // Time that went back is another run's.
        if self.ticks.back().is_some_and(|(last, _)| *last > newest_s) {
            self.over();
        }
        let last = self.ticks.back().map(|(t, _)| *t);
        for (age, figure) in ticks.iter().rev() {
            let (at, Figure::Chirp(t)) = (newest_s - f64::from(*age), figure) else { continue };
            if last.is_some_and(|last| at <= last + 1e-3) {
                continue;
            }
            // Ticks no frame saw are a gap, not a line drawn across it.
            if self.ticks.back().is_some_and(|(before, _)| at - before > UNSEEN_TICKS_S) {
                self.ticks.push_back((at, None));
            }
            self.ticks.push_back((at, t.note.filter(|_| t.sounds)));
        }
        let ago = |at: f64| age_s + (newest_s - at) as f32;
        while self.ticks.front().is_some_and(|(at, _)| ago(*at) > SUNG_S) {
            self.ticks.pop_front();
        }
        self.shown = self.ticks.iter().rev().map(|(at, note)| (ago(*at), *note)).collect();
    }
}

/// What a record said in this frame.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Reading {
    /// The newest tick and those just before it: how long before it each was heard, in seconds.
    Run(Vec<(f32, Figure)>),
    Vocoder(vocoder::VocoderLook),
    Match(voice_match::MatchLook),
}

/// A place on the wheel, degrees from C. All of one figure count from the same C, so a bracket and the
/// voice in it are not a turn apart.
fn degrees(note: f32) -> f32 {
    30.0 * (note - 60.0)
}

fn pair((a, b): (f32, f32)) -> (f32, f32) {
    (degrees(a), degrees(b))
}

impl Reading {
    /// The newest tick of a run.
    fn figure(&self) -> Option<&Figure> {
        match self {
            Self::Run(ticks) => ticks.first().map(|(_, f)| f),
            Self::Vocoder(_) | Self::Match(_) => None,
        }
    }

    /// The voice as a lamp, where `place` has it, with its trail. A run that keeps no level of the
    /// voice's own has a full lamp.
    fn lamp(&self, place: impl Fn(&Figure) -> Option<run_tick::Heard>, to: impl Fn(f32) -> f32) -> Option<Heard> {
        let Self::Run(ticks) = self else { return None };
        let now = ticks.first().and_then(|(_, f)| place(f))?;
        let trail = TRAIL_S.iter().rev().filter_map(|back| {
            let (age, f) = ticks.iter().find(|(age, _)| age >= back)?;
            Some((to(place(f)?.note), 1.0 - age / COLD_S))
        });
        Some(Heard { at: to(now.note), level: now.level.unwrap_or(1.0), gone: 0.0, trail: trail.collect() })
    }

    /// The figure this record draws while `lit` runs. `None` when it is another mode's, as it is for a
    /// moment after a change, or a policy's that has no figure.
    pub(super) fn look(&self, lit: StageMode) -> Option<Look> {
        let is = |mode| lit == mode || lit == StageMode::Off;
        match self {
            Self::Vocoder(v) if is(StageMode::Vocoder) => {
                // Under the foot of the scale nothing is heard, which is not a voice at -60.
                let at = v.level.map(|level| level - v.loud).filter(|db| *db > VOCODER_FLOOR_DB);
                let voice = at.map(|at| Heard { at, level: 1.0, gone: 0.0, trail: Vec::new() });
                Some(Look::Vocoder(VocoderLook { out: Some(v.out), sounds: v.out > VOCODER_FLOOR_DB, voice, words: Some(v.bands), ..Default::default() }))
            }
            Self::Match(m) if is(StageMode::Match) => {
                let mut turns = m.sent.resonators.iter().flatten();
                let resonators = Some(std::array::from_fn(|_| turns.next().copied().unwrap_or_default()));
                Some(Look::Match(MatchLook { synth: m.sent.bands, voice: m.heard.map(|h| h.voice), gone: 0.0, sounds: m.sent.sounds, resonators }))
            }
            Self::Vocoder(_) | Self::Match(_) => None,
            Self::Run(ticks) => match *self.figure()? {
                Figure::Sing(t) if is(StageMode::Sing) => {
                    let voice = self.lamp(|f| if let Figure::Sing(t) = f { t.voice } else { None }, degrees);
                    Some(Look::Sing(SingLook { turn: t.note.map(degrees), sounds: t.sounds, chosen: t.chosen, out: t.out, bracket: t.bracket.map(pair), voice }))
                }
                Figure::Robot(t) if is(StageMode::Robot) => {
                    let voice = self.lamp(|f| if let Figure::Robot(t) = f { t.voice } else { None }, degrees);
                    let bracket = t.bracket.map(pair);
                    let line = t.far.zip(voice.as_ref()).zip(bracket).map(|((far, voice), (a, b))| {
                        let end = if voice.at > b { b } else { a };
                        Line { end, way: voice.at - end, far, gone: 0.0 }
                    });
                    Some(Look::Robot(RobotLook { note: t.note, sounds: t.sounds, chosen: t.chosen, bracket, line, voice }))
                }
                Figure::Talkbox(t) if is(StageMode::Talkbox) => {
                    Some(Look::Talkbox(TalkboxLook { sent: Some(t.sent), heard: t.heard, gone: [0.0; 3], sounds: t.sounds, word: t.word }))
                }
                Figure::Voice(t) if is(StageMode::Voice) => Some(Look::Voice(VoiceLook { sent: Some(t.sent), heard: t.heard, gone: [0.0; 3], sounds: t.sounds })),
                Figure::Chirp(t) if is(StageMode::Chirp) => {
                    let path = ticks.iter().map_while(|(age, f)| if let Figure::Chirp(t) = f { t.note.map(|note| (*age, note)) } else { None });
                    let voice = self.lamp(|f| if let Figure::Chirp(t) = f { t.voice } else { None }, |note| note);
                    Some(Look::Chirp(ChirpLook { note: t.note, sounds: t.sounds, level: t.level, swing: t.swing, path: path.collect(), bracket: t.bracket, key: t.key, voice }))
                }
                Figure::Weird(t) if is(StageMode::Weird) => {
                    let knob = |i: usize| -> Vec<f32> { ticks.iter().map_while(|(_, f)| if let Figure::Weird(t) = f { Some(t.knobs[i]) } else { None }).collect() };
                    Some(Look::Weird(WeirdLook { sounds: t.sounds, knobs: std::array::from_fn(knob), grown: t.grown, bracket: t.bracket, wild: t.wild }))
                }
                _ => None,
            },
        }
    }

    /// CHIRP's energy, 0 calm to 1 wild, while a character performs.
    pub fn energy(&self) -> Option<f32> {
        match self.figure()? {
            Figure::Chirp(t) => t.energy,
            _ => None,
        }
    }

    /// What sets WEIRD's speed: the jaw, the mouth and the highest key, 0 to 1.
    pub fn speeds(&self) -> [Option<f32>; 3] {
        match self.figure() {
            Some(Figure::Weird(t)) => t.speeds,
            _ => [None; 3],
        }
    }
}

/// What of the page moves by itself in a performance: while it changes the page is drawn at the full
/// rate.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Shown {
    pub look: Option<Look>,
    /// ENERGY, or JAW, MOUTH and KEYS.
    pub dials: [Option<f32>; 3],
    pub volumes: [u8; 3],
    pub keys: [u128; 3],
    pub heard: bool,
}

/// The record the page holds open, and what it said last.
#[derive(Default)]
pub(crate) struct Live {
    watch: Option<Watch>,
    /// When the page was drawn last.
    drawn: Option<Instant>,
    sung: Sung,
    /// The figure's marks, as they stand on the page.
    calm: calm::Calm,
    /// When HEARD last had a voice.
    heard: Option<Instant>,
    /// Since when the voice has stood over the gate.
    over_since: Option<Instant>,
    /// What moved last, and when.
    shown: Option<Shown>,
    moved: Option<Instant>,
    /// What a test has the record say.
    #[cfg(test)]
    pub test: Option<Reading>,
    /// What the record said in the last frame, before it was settled.
    #[cfg(test)]
    pub(super) record: Option<Look>,
}

impl Live {
    /// Hold the record of `source` open, or none, and read it.
    pub(super) fn read(&mut self, source: Option<Source>, engine: &Engine, hub: &AudioHub, server: Option<&Ps3300McpServer>, now: Instant) -> Option<Reading> {
        self.drawn = Some(now);
        if self.watch.as_ref().map(Watch::source) != source {
            self.sung.over();
            // The old one goes before the new one opens.
            self.watch = None;
            self.watch = match source {
                None => None,
                Some(Source::Run) => Some(Watch::Run(engine.run_ticks().watch())),
                Some(Source::Vocoder) => Some(Watch::Vocoder(hub.vocoder_look())),
                Some(Source::Match) => server.map(|s| Watch::Match(s.match_look())),
            };
        }
        #[cfg(test)]
        if self.test.is_some() {
            let reading = self.test.clone().filter(|_| source.is_some());
            self.sung.over();
            self.sung.hear(reading.as_ref(), 0.0, 0.0);
            return reading;
        }
        let (reading, when) = self.watch.as_ref().and_then(Watch::read).unzip();
        let (newest_s, age_s) = when.unwrap_or_default();
        self.sung.hear(reading.as_ref(), newest_s, age_s);
        reading
    }

    /// What CHIRP has sung in the last [`SUNG_S`]: how long ago, newest first, and the note, none in a
    /// rest.
    pub(super) fn sung(&self) -> &[(f32, Option<f32>)] {
        &self.sung.shown
    }

    /// The figures are gone from sight.
    pub fn close(&mut self) {
        self.watch = None;
        self.sung.over();
        (self.heard, self.over_since, self.shown, self.moved) = (None, None, None, None);
        self.calm.over();
    }

    /// The figure of `reading` while `lit` runs, as the page draws it at `now` ([`calm`]). `None` where
    /// the record has none, and whatever stood there is then forgotten.
    pub(super) fn settled(&mut self, reading: Option<&Reading>, lit: StageMode, linked: bool, now: Instant) -> Option<Look> {
        let look = reading.and_then(|r| r.look(lit));
        #[cfg(test)]
        self.record.clone_from(&look);
        let Some(look) = look else {
            self.calm.over();
            return None;
        };
        Some(self.calm.show(look, linked, now))
    }

    /// Whether HEARD is lit, the voice standing `over_db` over the gate.
    pub(super) fn hears(&mut self, over_db: f32, now: Instant) -> bool {
        let lit = self.heard.is_some_and(|at| now.saturating_duration_since(at) < HEARD_STAYS);
        self.over_since = (over_db >= 0.0).then(|| self.over_since.unwrap_or(now));
        let lasts = self.over_since.is_some_and(|at| now.saturating_duration_since(at) >= HEARD_AFTER);
        if lasts || (lit && over_db >= -HEARD_UNDER_DB) {
            self.heard = Some(now);
            return true;
        }
        lit
    }

    /// Let go of the record once the page has not been drawn for [`UNSEEN`]. Gives how long to wait
    /// before looking again, while one is held.
    pub fn close_unseen(&mut self, now: Instant) -> Option<Duration> {
        self.watch.as_ref()?;
        let ago = self.drawn.map_or(UNSEEN, |at| now.saturating_duration_since(at));
        if ago >= UNSEEN {
            self.close();
            return None;
        }
        Some(UNSEEN - ago)
    }

    /// The page shows `shown` now. A figure that came or went with a turn of DISPLAY has not moved.
    pub(super) fn shows(&mut self, shown: Shown, now: Instant) {
        let turned = |was: &Shown| was.look.is_some() != shown.look.is_some();
        let same = |was: &Shown| if turned(was) { Shown { look: None, ..was.clone() } == Shown { look: None, ..shown.clone() } } else { *was == shown };
        if self.shown.as_ref().is_some_and(|was| !same(was)) {
            self.moved = Some(now);
        }
        self.shown = Some(shown);
    }

    /// Something the page shows has just moved, or what CHIRP sang still passes along its scale.
    pub fn moves(&self, now: Instant) -> bool {
        self.sung.ticks.iter().any(|(_, note)| note.is_some()) || self.moved.is_some_and(|at| now.saturating_duration_since(at) < STILL_AFTER)
    }

    /// Tests: whether a record is held open.
    #[cfg(test)]
    pub fn open(&self) -> bool {
        self.watch.is_some()
    }
}

#[cfg(test)]
mod runs;
#[cfg(test)]
pub(crate) mod tests;
