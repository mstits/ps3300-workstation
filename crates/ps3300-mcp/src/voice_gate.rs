//! The gate a run holds between the room and the voice.
//!
//! The modes open at a fixed level, less SENSITIVITY. A room louder than that opens them by itself:
//! CHIRP whistled at nobody. So a run learns how loud its room is, from what the mic hears while no key
//! is down and nothing in it has a pitch, and lets a sound through when it is over the mode's own gate
//! and either stands over the room or has a pitch. A quiet room leaves the mode's own gate as it was.
//!
//! What stays under is handed on [`Heard::lower_db`] lower for level tracking.
//! A rejected room frame cannot supply a consonant or a burst.

use std::collections::VecDeque;

use ps3300_audio::voice::LiveVoiceFrame;

/// How far back the room is known by, in ticks of 10 ms, and how many it takes to know it at all.
const ROOM_TICKS: usize = 400;
const KNOWN_AFTER: usize = 50;
/// How often the room is worked out again, ticks.
const AGAIN_EVERY: usize = 10;
/// Sound is over the room at this much over its loud moments (the 95th percentile), or this much over
/// its quiet ones (the 20th), whichever is lower. The second keeps a whisper: it has gaps down to the
/// room, and a noisy room does not. Design choices, held against a room between -39 and -55 dBFS.
const OVER_LOUD_DB: f32 = 4.0;
const OVER_QUIET_DB: f32 = 19.0;
/// The most a room raises the gate by, dB.
const MOST_DB: f32 = 24.0;
/// Under the room, a pitch counts once it has lasted this many ticks: noise reads as one now and then.
const PITCH_LASTS: usize = 3;
/// Ticks after the last pitch that may still be speech, and are not the room's.
const SPEECH_TAIL: usize = 30;
/// Under this before a run there was no signal at all: lower than the noise of any mic and its preamp.
/// A design choice.
const NO_SIGNAL_DBFS: f32 = -110.0;

/// What the gate makes of one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    /// How far the sound stands over the gate, dB. At least 0 while it is let through.
    pub over_db: f32,
    /// What a sound that is not let through reads lower by, dB; 0 for one that is.
    pub lower_db: f32,
}

/// The room of one run. Levels are the mic's own, before the trim a run learns of the voice.
#[derive(Debug, Default)]
pub struct VoiceGate {
    levels: VecDeque<f32>,
    /// The level a sound without a pitch must stand over, once the room is known.
    room_dbfs: Option<f32>,
    fresh: usize,
    pitched: usize,
    since_pitch: usize,
}

fn at(sorted: &[f32], share: f32) -> f32 {
    sorted[((sorted.len() - 1) as f32 * share).round() as usize]
}

impl VoiceGate {
    /// A gate that knows the room from `before`, what the mic heard before the run, oldest first. A mic
    /// just opened, or muted until now, gave no signal for a part of it, and that is not a quiet room.
    pub fn knowing(before: &[f32], sample_rate: u32) -> Self {
        let mut gate = Self { since_pitch: SPEECH_TAIL, ..Self::default() };
        let hop = (sample_rate as usize / 100).max(1);
        for w in before.windows(2 * hop).step_by(hop) {
            let power = w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32;
            let level = 10.0 * power.max(1e-12).log10();
            if level > NO_SIGNAL_DBFS {
                gate.keep(level);
            }
        }
        gate.know();
        gate
    }

    fn keep(&mut self, level: f32) {
        if self.levels.len() == ROOM_TICKS {
            self.levels.pop_front();
        }
        self.levels.push_back(level);
        self.fresh += 1;
    }

    fn know(&mut self) {
        self.fresh = 0;
        if self.levels.len() < KNOWN_AFTER {
            return;
        }
        let mut sorted: Vec<f32> = self.levels.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);
        self.room_dbfs = Some((at(&sorted, 0.95) + OVER_LOUD_DB).min(at(&sorted, 0.2) + OVER_QUIET_DB));
    }

    /// One tick: `f` as read with `trim_db` on it, against the mode's own gate, `keys` down or not. A
    /// frame that is not let through is lowered in place, and so are its `bands`.
    pub fn hear(&mut self, f: &mut LiveVoiceFrame, bands: &mut [f32], trim_db: f32, gate_dbfs: f32, keys: bool) -> Heard {
        let pitch = f.midi.is_some();
        self.pitched = if pitch { self.pitched + 1 } else { 0 };
        self.since_pitch = if pitch || f.under_gate_midi.is_some() { 0 } else { self.since_pitch.saturating_add(1) };
        if !keys && self.since_pitch >= SPEECH_TAIL && f.level_dbfs.is_finite() {
            self.keep(f.level_dbfs - trim_db);
            if self.fresh >= AGAIN_EVERY {
                self.know();
            }
        }
        let lift = self.room_dbfs.map_or(0.0, |room| (room + trim_db - gate_dbfs).clamp(0.0, MOST_DB));
        let over_db = f.level_dbfs - gate_dbfs - lift;
        if over_db >= 0.0 || (f.level_dbfs >= gate_dbfs && self.pitched >= PITCH_LASTS) {
            return Heard { over_db: over_db.max(0.0), lower_db: 0.0 };
        }
        if lift > 0.0 {
            *f = LiveVoiceFrame {
                level_dbfs: f.level_dbfs - lift,
                // These triggers compare against the learned voice. Subtracting the
                // lift alone can still start a chirp before a voice has been heard.
                consonant_dbfs: -120.0,
                burst_dbfs: -120.0,
                under_gate_midi: f.midi.or(f.under_gate_midi),
                ..Default::default()
            };
            bands.iter_mut().for_each(|b| *b -= lift);
        }
        Heard { over_db, lower_db: lift }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE: f32 = -54.0;

    fn frame(level_dbfs: f32, midi: Option<f32>) -> LiveVoiceFrame {
        LiveVoiceFrame { level_dbfs, consonant_dbfs: level_dbfs, burst_dbfs: level_dbfs, midi, ..Default::default() }
    }

    /// A room that moves between -39 and -55 dBFS over two seconds.
    fn room(tick: usize) -> f32 {
        -47.0 + 8.0 * (tick as f32 / 200.0 * std::f32::consts::TAU).sin()
    }

    fn heard(gate: &mut VoiceGate, level: f32, midi: Option<f32>, keys: bool) -> Heard {
        gate.hear(&mut frame(level, midi), &mut [], 0.0, GATE, keys)
    }

    /// Once the room is known nothing of it is let through, and its levels read under the mode's gate.
    /// A voice in it is let through at any level over the mode's own gate, and a whisper over the room.
    /// Seen failing with `lift` at 0: the room was let through at the first tick, 7 dB over the gate.
    #[test]
    fn a_noisy_room_is_no_voice_and_a_voice_in_it_is() {
        let mut gate = VoiceGate::default();
        for t in 0..400 {
            heard(&mut gate, room(t), None, false);
        }
        for t in 400..1400 {
            let mut f = frame(room(t), None);
            let h = gate.hear(&mut f, &mut [], 0.0, GATE, false);
            assert!(h.over_db < -2.0 && f.level_dbfs < GATE, "tick {t} at {:.1} dBFS: {h:?}, read as {:.1}", room(t), f.level_dbfs);
        }
        assert!(heard(&mut gate, -30.0, None, false).over_db >= 0.0, "a whisper over the room");
        let sung: Vec<Heard> = (0..4).map(|_| heard(&mut gate, -44.0, Some(57.0), false)).collect();
        assert!(sung[3].over_db >= 0.0 && sung[3].lower_db == 0.0, "a soft voice under the room's loud moments: {sung:?}");
    }

    /// A quiet room leaves the mode's own gate alone.
    #[test]
    fn a_quiet_room_changes_nothing() {
        let mut gate = VoiceGate::default();
        for _ in 0..400 {
            heard(&mut gate, -76.0, None, false);
        }
        assert_eq!(heard(&mut gate, GATE, None, false), Heard { over_db: 0.0, lower_db: 0.0 });
        assert_eq!(heard(&mut gate, GATE - 1.0, None, false), Heard { over_db: -1.0, lower_db: 0.0 });
    }

    /// Keys down teach it nothing of the room, and neither do speech and the consonants in it: the synth
    /// is in the mic then, and a loud word is not the room. A whisper with its gaps still comes through.
    /// Seen failing with every tick kept: the gate stood at -16 dBFS after the words.
    #[test]
    fn keys_and_speech_are_not_the_room() {
        let mut gate = VoiceGate::default();
        for _ in 0..400 {
            heard(&mut gate, -76.0, None, false);
        }
        let before = gate.room_dbfs;
        for t in 0..1000 {
            heard(&mut gate, -20.0, None, true);
            heard(&mut gate, -20.0, (t % 40 < 25).then_some(57.0), false);
        }
        assert_eq!(gate.room_dbfs, before);
        for t in 0..800 {
            let whispers = t % 100 < 65;
            let h = heard(&mut gate, if whispers { -35.0 } else { -76.0 }, None, false);
            assert_eq!(h.over_db >= 0.0, whispers, "tick {t}: {h:?}, the room at {:?}", gate.room_dbfs);
        }
    }

    /// The trim a run learns moves the voice and the room together, and the run knows the room from what
    /// the mic heard before it began. Seen failing with the trim left out of the lift: 8 dB of trim
    /// let the room through. And with the 1.5 s before the mic was opened kept as its quiet: the room
    /// stood 15 dB over the gate at the first tick.
    #[test]
    fn the_trim_moves_the_room_too_and_the_room_is_known_from_before() {
        let mut s = 12345u32;
        let noise: Vec<f32> = (0..64_000)
            .map(|i| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let n = (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
                n * 1.73 * 10f32.powf(room(i / 160) / 20.0)
            })
            .collect();
        let just_opened: Vec<f32> = [&[0.0; 24_000], &noise[24_000..]].concat();
        for before in [&noise, &just_opened] {
            let mut gate = VoiceGate::knowing(before, 16_000);
            for t in 0..400 {
                let trim = if t < 200 { 0.0 } else { 8.0 };
                let h = gate.hear(&mut frame(room(t) + trim, None), &mut [], trim, GATE, false);
                assert!(h.over_db < 0.0, "tick {t}: {h:?}");
            }
        }
        assert_eq!(VoiceGate::knowing(&noise[..1600], 16_000).room_dbfs, None, "a tenth of a second is too little");
    }
}
