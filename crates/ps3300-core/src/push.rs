//! The push: one gesture, 0 to 1, that turns a running Stage mode's own character up while a person
//! holds it, and is gone when they let go.
//!
//! [`PUSHES`] says, per mode, the word for it and what moves. The Stage page and the documentation
//! read that table. `policy::Runner` reads the amount from `PolicyInputs::push` each tick, beside
//! the voice and the keys, and eases it (`EASE_S`), so a jump of the hand is a short glide in the
//! sound. At 0 none of this runs: the mode sends what it sends without it.
//!
//! What a push moves goes three ways, and each has its own way back:
//!
//! - knobs (`Layer`). The mode runs as it does without a push, and the layer changes the values of
//!   some CCs on their way out. It remembers what the mode wants for each, so the end of a push
//!   sends exactly that, also while the voice is silent and the mode's rules hold. A field moved by
//!   anyone else during the push becomes the value it goes back to. The layer never writes a mixer
//!   volume;
//! - volumes. The mode's own level rule reads higher (`louder`), before its range, the speaker saver
//!   and whatever else caps it, and sends its own value the tick the push is over;
//! - notes. More of them are asked for, last, so the cap on notes cuts them first, and they stop
//!   with the push.
//!
//! What ends a push: the caller gives 0, or a policy with no push takes over (`Runner::replace`).
//! When the run stops, the run's put-back returns every field and note with the rest. Who gives the
//! amount, and what makes them give 0, is in `policy_tools`' module doc in ps3300-mcp.

use crate::cc::panel;
use crate::codec::{bipolar_to_cc, cc_to_bipolar, cc_to_unit, unit_to_cc};
use crate::curves;
use crate::hardware::{CcTarget, HardwarePatch};
use crate::policy::Write;

/// What a push does to one Stage mode, as the page and the documentation say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Push {
    /// The mode by its policy's name (`policy::FACTORY`); `patch` is Stage with no mode.
    pub mode: &'static str,
    /// What the person hears more of: a comparative, at most `WORD_MOST` letters.
    pub word: &'static str,
    /// What moves, in the synth's own names.
    pub moves: &'static str,
}

/// The most letters a push's word has room for on the page.
pub const WORD_MOST: usize = 16;

/// Every mode's push, in the page's order.
pub const PUSHES: [Push; 9] = [
    Push { mode: "patch", word: "unavailable", moves: "PATCH has no running mode and sends no push" },
    Push { mode: "chirp", word: "wilder", moves: "MG1 INT on LEFT and the volumes of CENTER and RIGHT; on Chirp's own phrases, their speed and how far each syllable is thrown" },
    Push { mode: "weird", word: "weirder", moves: "the speed and the reach of every moving knob, and MG1 INT and AMP MOD on every panel" },
    Push { mode: "vocoder", word: "more voices", moves: "FINE on CENTER and RIGHT, then up to three more notes for each of the four lowest held" },
    Push { mode: "robot", word: "more metallic", moves: "AMP MOD and MG1 INT on CENTER, from the MG1 that already beats there" },
    Push { mode: "talkbox", word: "stronger vowels", moves: "RESONANCE INT and the first two resonators on every panel" },
    Push { mode: "sing", word: "fuller chord", moves: "the volumes of CENTER and RIGHT, then an octave of each chord note" },
    Push { mode: "voice", word: "more hiss", moves: "the volume of RIGHT, which is noise, under the whole voice" },
    Push { mode: "match", word: "deeper", moves: "every resonator, CUT OFF and the balance of the panels, matched to your voice from a longer throat, then the octave under each note" },
];

/// The push of the policy named `policy`, by its name as its figure is found (`run_tick::Mode::of`).
/// chirp_voice has Chirp's. `None` for a policy the person wrote.
pub fn of(policy: &str) -> Option<&'static Push> {
    let mode = if policy == "chirp_voice" { "chirp" } else { policy };
    PUSHES.iter().find(|p| p.mode == mode && Pushed::of(policy).is_some())
}

/// A mode whose runner answers a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pushed {
    Chirp,
    Weird,
    Vocoder,
    Robot,
    Talkbox,
    Sing,
    Voice,
    Match,
}

impl Pushed {
    pub fn of(policy: &str) -> Option<Self> {
        Some(match policy {
            "chirp" | "chirp_voice" => Self::Chirp,
            "weird" => Self::Weird,
            "vocoder" => Self::Vocoder,
            "robot" => Self::Robot,
            "talkbox" => Self::Talkbox,
            "sing" => Self::Sing,
            "voice" => Self::Voice,
            "match" => Self::Match,
            _ => return None,
        })
    }

    /// The fields a push moves that are no volume, whichever rules the policy has.
    pub fn fields(self) -> &'static [(CcTarget, u8)] {
        const fn p(n: u8, cc: u8) -> (CcTarget, u8) {
            (CcTarget::Panel(n), cc)
        }
        const CHIRP: [(CcTarget, u8); 1] = [p(0, panel::SG_MOD_MG1)];
        const WEIRD: [(CcTarget, u8); 6] = [
            p(0, panel::SG_MOD_MG1),
            p(1, panel::SG_MOD_MG1),
            p(2, panel::SG_MOD_MG1),
            p(0, panel::AMP_MOD),
            p(1, panel::AMP_MOD),
            p(2, panel::AMP_MOD),
        ];
        const VOCODER: [(CcTarget, u8); 2] = [p(1, panel::SG_FINE), p(2, panel::SG_FINE)];
        const ROBOT: [(CcTarget, u8); 4] = [p(1, panel::AMP_MOD), p(1, panel::SG_MOD_ON), p(1, panel::SG_MOD_EXT), p(1, panel::SG_MOD_MG1)];
        const TALKBOX: [(CcTarget, u8); 9] = [
            p(0, panel::RESO_INT),
            p(1, panel::RESO_INT),
            p(2, panel::RESO_INT),
            p(0, panel::RESO_1),
            p(1, panel::RESO_1),
            p(2, panel::RESO_1),
            p(0, panel::RESO_2),
            p(1, panel::RESO_2),
            p(2, panel::RESO_2),
        ];
        match self {
            Self::Chirp => &CHIRP,
            Self::Weird => &WEIRD,
            Self::Vocoder => &VOCODER,
            Self::Robot => &ROBOT,
            Self::Talkbox => &TALKBOX,
            Self::Sing | Self::Voice | Self::Match => &[],
        }
    }
}

/// The time constant a push follows the hand with, s, both ways. A design choice: a full push is
/// 95% there in 0.15 s.
pub const EASE_S: f64 = 0.05;
/// Nearer than this to where the hand is, a push is there. What is left of it is under a tenth of a
/// CC step on every knob but the talkbox's, and ends the glide at exactly 0.
const THERE: f64 = 0.002;

/// Chirp: how deep LEFT's 22 Hz scream goes at a full push, a knob value. `curves::SG_MG1_DEPTH`
/// reads 763 cents either way there; the voice alone reaches 0.05.
const CHIRP_SCREAM: f64 = 0.16;
/// Chirp's own phrases: how far a full push throws a syllable up or down, semitones, inside the
/// range the character performs in. A design choice, not judged by ear.
pub(crate) const CHIRP_THROW_ST: f32 = 12.0;
/// Chirp and Sing: how much louder the voice reads to the panels that wait for a loud one, dB.
/// It is half the 24 dB their volumes open over, so a soft voice brings them in and silence does not.
pub(crate) const LOUDER_DB: f64 = 12.0;
/// Weird: what a full push adds to MG1 INT and AMP MOD, LEFT's, CENTER's and RIGHT's. On its own
/// MG1 INT stays under 0.03 on LEFT and CENTER and under 0.12 on RIGHT. At 0.4 everywhere the mode
/// was one wash of noise, so the sum stays at 0.25 or under.
const WEIRD_PITCH: [f64; 3] = [0.09, 0.09, 0.13];
const WEIRD_AMP: [f64; 3] = [0.35, 0.35, 0.3];
/// Vocoder: how much further CENTER and RIGHT stand from the note, cents either way.
const VOCODER_WIDER_CENTS: f64 = 18.0;
/// Robot: how deep CENTER's 70 Hz MG1 goes into its pitch at a full push, a knob value.
const ROBOT_CLANG: f64 = 0.10;
/// Robot: how long CENTER's modulation stands at depth 0 before its switch turns, and after it turns
/// back, s: three ticks, so the switch and the depth never leave the wrong way round. Then how long
/// the depth takes to open.
const ROBOT_SWITCH_S: f64 = 0.03;
const ROBOT_OPEN_S: f64 = 0.1;
/// The first two formants of a neutral mouth, Hz: Talkbox draws a vowel away from them.
const MIDDLE_HZ: [f64; 2] = [500.0, 1500.0];
/// Talkbox: how far. A formant an octave from its middle goes 1 plus this many octaves at a full push.
const TALKBOX_DRAWN: [f64; 2] = [0.35, 0.5];
/// Voice: how far under the loudest hiss RIGHT's noise reads at the start of a push, dB, against a
/// voice at its own loud level: the span of its map, so it comes in from nothing.
const VOICE_HISS_DB: f64 = 24.0;
/// The push at which each further note comes in, and how far under that it goes again.
const NOTES_AT: [f64; 3] = [0.2, 0.45, 0.7];
const NOTES_LET_GO: f64 = 0.1;
/// Vocoder and Match: the most held notes that get more voices, the lowest.
const MORE_ON: usize = 4;

/// What the knobs of a push need to know of the mode on this tick.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Around {
    /// RIGHT is the hiss, on settings of its own.
    pub hissing: bool,
    /// Chirp's character has LEFT.
    pub performing: bool,
}

/// One field a push moves: what it is without the push, and what was last sent for it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Field {
    target: CcTarget,
    cc: u8,
    plain: u8,
    held: u8,
}

/// The push as the runner has it: the eased amount, the knobs it stands on and the notes it asks for.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Layer {
    mode: Option<Pushed>,
    at: f64,
    last_t: Option<f64>,
    fields: Vec<Field>,
    /// How many of `NOTES_AT` it is past.
    notes: usize,
    /// Robot: when the push began, and when it was last over, s.
    began: f64,
    over: Option<f64>,
}

impl Layer {
    /// How far the push is, eased, 0 to 1.
    pub fn at(&self) -> f64 {
        self.at
    }

    /// The mode it pushes and how far, while it is over 0.
    pub fn on(&self) -> Option<(Pushed, f64)> {
        self.mode.filter(|_| self.at > 0.0).map(|m| (m, self.at))
    }

    /// A swap laid another setup over the knobs it stands on, and `says` is what that has for one: there
    /// it goes back to.
    pub fn laid_over(&mut self, says: impl Fn(CcTarget, u8) -> Option<u8>) {
        for f in &mut self.fields {
            f.plain = says(f.target, f.cc).unwrap_or(f.plain);
        }
    }

    /// Follow `asked` to `now_s` for a policy whose push is `mode`'s. The fields of a policy swapped
    /// out go back where they are still as the push left them. Returns those writes, and `live` as it
    /// stands without the push when anything is pushed: what the switches and the character read.
    pub fn follow(&mut self, now_s: f64, asked: f32, mode: Option<Pushed>, live: &HardwarePatch) -> (Vec<Write>, Option<HardwarePatch>) {
        let mut back = Vec::new();
        if self.mode != mode {
            back = std::mem::take(self).fields.into_iter().filter(|f| live.get(f.target, f.cc) == f.held && f.held != f.plain).map(|f| f.write(f.plain)).collect();
            self.mode = mode;
        }
        let dt = self.last_t.replace(now_s).map_or(0.0, |t| (now_s - t).max(0.0));
        let asked = if asked.is_finite() && mode.is_some() { f64::from(asked).clamp(0.0, 1.0) } else { 0.0 };
        if self.at != asked {
            // From rest it moves on its first tick too, whenever the last one was.
            self.at += (asked - self.at) * (1.0 - (-dt.max(0.01) / EASE_S).exp());
            if (self.at - asked).abs() < THERE {
                self.at = asked;
            }
        }
        self.notes = NOTES_AT.iter().enumerate().filter(|&(k, &on)| self.at >= if k < self.notes { on - NOTES_LET_GO } else { on }).count();
        for f in &mut self.fields {
            // Somebody else moved it: that is where it goes back to.
            let now = live.get(f.target, f.cc);
            if now != f.held {
                (f.plain, f.held) = (now, now);
            }
        }
        if self.fields.is_empty() && back.is_empty() {
            return (back, None);
        }
        let mut without = live.clone();
        back.iter().for_each(|w| without.set(w.target, w.cc, w.value));
        self.fields.iter().for_each(|f| without.set(f.target, f.cc, f.plain));
        (back, Some(without))
    }

    /// Put the push on this tick's `writes`, the mode's own, over `live`: the value a write has for a
    /// field here becomes what the field goes back to, and the pushed value takes its place. `ruled`
    /// says whether the policy writes a field itself. At most one write a field.
    pub fn over(&mut self, now_s: f64, around: Around, live: &HardwarePatch, ruled: impl Fn(CcTarget, u8) -> bool, writes: &mut Vec<Write>) {
        let Some(mode) = self.mode else { return };
        if self.at <= 0.0 && self.fields.is_empty() {
            return;
        }
        if self.fields.is_empty() {
            // chirp_voice has no scream of its own, and its LEFT is only ever the character's.
            let has = |t, cc| mode != Pushed::Chirp || ruled(t, cc);
            let fields = mode.fields().iter().filter(|&&(t, cc)| has(t, cc));
            self.fields = fields.map(|&(target, cc)| Field { target, cc, plain: live.get(target, cc), held: live.get(target, cc) }).collect();
            (self.began, self.over) = (now_s, None);
        }
        for f in &mut self.fields {
            if let Some(w) = writes.iter().rev().find(|w| (w.target, w.cc) == (f.target, f.cc)) {
                f.plain = w.value;
            }
        }
        writes.retain(|w| !self.fields.iter().any(|f| (w.target, w.cc) == (f.target, f.cc)));
        let done = self.settled(mode, now_s);
        for i in 0..self.fields.len() {
            let f = self.fields[i];
            let v = if done { f.plain } else { self.pushed(mode, f, now_s, around) };
            if v != live.get(f.target, f.cc) {
                writes.push(f.write(v));
            }
            self.fields[i].held = v;
        }
        if done {
            self.fields.clear();
        }
    }

    /// Whether the push is over and every field goes back now. Robot's switch turns back first.
    fn settled(&mut self, mode: Pushed, now_s: f64) -> bool {
        if self.at > 0.0 {
            if self.over.take().is_some() {
                self.began = now_s;
            }
            return false;
        }
        let over = *self.over.get_or_insert(now_s);
        mode != Pushed::Robot || now_s - over >= ROBOT_SWITCH_S - 1e-6
    }

    /// What `f` is sent at.
    fn pushed(&self, mode: Pushed, f: Field, now_s: f64, around: Around) -> u8 {
        let at = self.at;
        let CcTarget::Panel(p) = f.target else { return f.plain };
        let p = usize::from(p.min(2));
        let knob = f64::from(cc_to_unit(f.plain));
        let unit = |v: f64| unit_to_cc(v as f32);
        match (mode, f.cc) {
            (Pushed::Chirp, _) if around.performing => f.plain,
            (Pushed::Chirp, _) => unit((knob + at * CHIRP_SCREAM).min(CHIRP_SCREAM.max(knob))),
            (Pushed::Weird, panel::SG_MOD_MG1) => unit(knob + at * WEIRD_PITCH[p]),
            (Pushed::Weird, _) => unit(knob + at * WEIRD_AMP[p]),
            (Pushed::Vocoder, _) => {
                let way = if p == 1 { 1.0 } else { -1.0 };
                bipolar_to_cc(cc_to_bipolar(f.plain, 100.0) + (way * at * VOCODER_WIDER_CENTS) as f32, 100.0)
            }
            (Pushed::Robot, panel::AMP_MOD) => unit(knob + at * (1.0 - knob)),
            (Pushed::Robot, cc) => {
                let is = |c: u8| self.fields.iter().find(|f| f.cc == c).map_or(0, |f| f.plain);
                let was_on = crate::codec::cc_to_switch(is(panel::SG_MOD_ON));
                let turned = at > 0.0 && now_s - self.began >= ROBOT_SWITCH_S - 1e-6;
                let open = ((now_s - self.began - ROBOT_SWITCH_S) / ROBOT_OPEN_S).clamp(0.0, 1.0);
                match cc {
                    // The person's own modulation there goes on, and the push only deepens it.
                    panel::SG_MOD_MG1 if was_on => unit(knob.max(at * open * ROBOT_CLANG)),
                    _ if was_on => f.plain,
                    panel::SG_MOD_ON => crate::codec::switch_to_cc(turned),
                    panel::SG_MOD_MG1 if turned => unit(at * open * ROBOT_CLANG),
                    _ => 0,
                }
            }
            (Pushed::Talkbox, _) if around.hissing && p == 2 => f.plain,
            (Pushed::Talkbox, panel::RESO_INT) => unit(knob + at * (1.0 - knob)),
            (Pushed::Talkbox, cc) => {
                let band = usize::from(cc != panel::RESO_1);
                let (curve, middle) = (&curves::RESO[band], MIDDLE_HZ[band]);
                let hz = curve.forward(knob).value;
                unit(curve.inverse(middle * (hz / middle).powf(1.0 + at * TALKBOX_DRAWN[band])).knob)
            }
            (Pushed::Sing | Pushed::Voice | Pushed::Match, _) => f.plain,
        }
    }

    /// The notes the push adds to `held`, each a panel (0-based) and a key, for Vocoder and
    /// Match: at each step one more on every one of the lowest four. Match gets the octave under, on
    /// LEFT, CENTER and RIGHT in turn. On Vocoder one note alone gets the fifth on CENTER, the octave
    /// on RIGHT and the octave under on LEFT; a chord gets octaves only, so no fifth clashes with
    /// what is played. A note that is `taken` leaves its place to the next in its row.
    /// `single` puts all of them on LEFT's channel, which plays every panel there.
    pub fn more_notes(&self, held: &[u8], single: bool, taken: impl Fn(usize, i32) -> bool) -> Vec<(usize, i32)> {
        const ALONE: [(usize, &[i32]); 3] = [(1, &[7, 12, 19]), (2, &[12, 19, 24]), (0, &[-12, 24])];
        const CHORD: [(usize, &[i32]); 3] = [(1, &[12, 24]), (2, &[-12, 24]), (0, &[12, 24])];
        const UNDER: [(usize, &[i32]); 3] = [(0, &[-12]), (1, &[-12]), (2, &[-12])];
        let more = match self.mode {
            Some(Pushed::Match) => UNDER,
            _ if held.len() > 1 => CHORD,
            _ => ALONE,
        };
        let mut notes: Vec<(usize, i32)> = Vec::new();
        for (p, by) in more.into_iter().take(self.notes) {
            let p = if single { 0 } else { p };
            for &k in held.iter().take(MORE_ON) {
                let free = by.iter().map(|b| (p, i32::from(k) + b)).find(|n| !taken(n.0, n.1) && !notes.contains(n));
                notes.extend(free);
            }
        }
        notes
    }

    /// The semitones the push doubles a chord note on panel `p` (0-based) at, for Sing: the third an
    /// octave down first, then the fifth an octave up, then the root an octave down.
    pub fn sing_octave(&self, p: usize) -> Option<i32> {
        const STEP: [(usize, i32); 3] = [(2, -12), (1, 12), (0, -12)];
        STEP.into_iter().take(self.notes).find(|s| s.0 == p).map(|s| s.1)
    }
}

impl Field {
    fn write(self, value: u8) -> Write {
        Write { target: self.target, cc: self.cc, value }
    }
}

/// What the level rule `id` of a pushed mode reads, for a rule reading `value` whose map ends at
/// `top`, with the voice `own_db` against its own loud level. `None` for a rule the push leaves alone.
pub(crate) fn louder(mode: Pushed, at: f64, id: &str, value: f64, top: f64, own_db: Option<f64>) -> Option<f64> {
    match (mode, id) {
        (Pushed::Chirp, "jaw_level" | "siren_level") | (Pushed::Sing, "bloom_2" | "bloom_3") => Some(value + at * LOUDER_DB),
        // RIGHT's noise as loud as an "s" at a full push on a voice at its own loud level, and as
        // much quieter as the voice is.
        // Squared, so half a push is most of the way: the ear hears little of the first dB.
        (Pushed::Voice, "p3_consonant") => Some(value.max(top + own_db? - (1.0 - at).powi(2) * VOICE_HISS_DB)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
