//! The input trim a voice mode learns: how many dB to add to the mic so this singer, on this mic,
//! at this gain, stands where the fixed gates expect a voice.
//!
//! The note gate, the voice gate and Sing's hiss switch are levels in dBFS, set on one voice and
//! one mic. The loud levels of 43 recorded takes ran from -9 to -43 dBFS (2026-12-18), so no one
//! gate suits them. The trim is a slow automatic gain: the loud level comes from a count of the
//! pitched readings that fades over the last `VOICE_READINGS` of them, so a new singer or a moved
//! mic takes over in under a minute of singing, and nobody is asked to calibrate.
//!
//! It also hears a voice under the gate, by its pitch (`LiveVoiceFrame::under_gate_midi`), or a
//! voice too quiet to open the gate would never be learned. What keeps it from learning anything
//! else: a steady hum is its own floor, so nothing steady stands `OVER_FLOOR_DB` over it; the
//! caller says when the synth may be in the mic; and the trim never lifts the room's noise to the
//! gate. It moves only while no voice sounds, so no held note swells.

/// The loud level, dBFS, a quiet voice is brought to. Four Stage takes sung at the gain the gates
/// were set at stood at -20 to -33.
pub const LOUD_DBFS: f64 = -24.0;
/// How far the trim may go, dB. It only lifts: turning loud singers down 12 dB shut the gate on
/// their soft phrases (Talkbox sounded on 86% of the sung ticks of 43 takes, against 88%).
pub const MOST_DB: [f64; 2] = [0.0, 24.0];
/// The trim stays where it is until the voice stands this far from where it would put it, dB.
pub const SLACK_DB: f64 = 6.0;
/// Pitched readings before the first move, 100 a second: 3 s of voice.
pub const FIRST_READINGS: f64 = 300.0;
/// The count of pitched readings fades over this many, 30 s of voice.
pub const VOICE_READINGS: f64 = 3000.0;
/// The floor's count fades over this many ticks, 10 s.
pub const FLOOR_TICKS: f64 = 1000.0;
/// A pitched reading counts as a voice this far over the floor, dB.
pub const OVER_FLOOR_DB: f64 = 12.0;
/// The lifted floor stays this far under the voice gate, dB.
pub const FLOOR_UNDER_GATE_DB: f64 = 6.0;
/// How long no voice has sounded before the trim moves, s.
pub const QUIET_S: f64 = 0.2;
const LOUD_QUANTILE: f64 = 0.9;
const FLOOR_QUANTILE: f64 = 0.1;
/// Levels are counted in 1 dB bins from this, dBFS.
const LOWEST_DBFS: f64 = -120.0;
const BINS: usize = 121;

/// Counts of levels, 1 dB bins, older ones fading.
#[derive(Debug, Clone, Default, PartialEq)]
struct Fading {
    counts: Vec<f64>,
}

impl Fading {
    fn add(&mut self, level: f64, over: f64) {
        self.counts.resize(BINS, 0.0);
        self.counts.iter_mut().for_each(|c| *c *= 1.0 - 1.0 / over);
        self.counts[((level - LOWEST_DBFS).max(0.0) as usize).min(BINS - 1)] += 1.0;
    }

    fn weight(&self) -> f64 {
        self.counts.iter().sum()
    }

    fn quantile(&self, q: f64) -> Option<f64> {
        let want = self.weight() * q;
        let mut seen = 0.0;
        let bin = self.counts.iter().position(|&c| {
            seen += c;
            c > 0.0 && seen >= want
        })?;
        Some(LOWEST_DBFS + bin as f64)
    }
}

/// One tick's level as the trim reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    /// The mic's level with the trim on it, dBFS.
    pub level_dbfs: f64,
    /// A pitch was found, over the gate or under it.
    pub pitched: bool,
    /// The synth may be in this reading, so it may not be the singer's.
    pub synth: bool,
}

/// What a run knows of the mic's gain, and the trim it has set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputTrim {
    db: f64,
    /// Levels as the mic gave them, before the trim: the pitched ones, and every tick's.
    voice: Fading,
    floor: Fading,
    voiced_at: Option<f64>,
}

impl InputTrim {
    /// Start where an earlier run left off: its trim and its count of the voice's levels.
    pub fn from_earlier(db: f64, voice: &[f64]) -> Self {
        let counts = if voice.len() == BINS { voice.to_vec() } else { Vec::new() };
        Self { db: db.round().clamp(MOST_DB[0], MOST_DB[1]), voice: Fading { counts }, ..Default::default() }
    }

    /// The trim, whole dB.
    pub fn db(&self) -> f64 {
        self.db
    }

    pub fn voice_levels(&self) -> &[f64] {
        &self.voice.counts
    }

    /// Whether `FIRST_READINGS` of the voice have been heard, here or in an earlier run.
    pub fn knows_the_voice(&self) -> bool {
        self.voice.weight() >= FIRST_READINGS
    }

    /// One tick. Returns how far the trim moved, dB, when it did: every level kept with the old
    /// trim on it then moves by as much.
    pub fn hear(&mut self, now_s: f64, h: Heard, gate_dbfs: f64) -> Option<f64> {
        if !h.level_dbfs.is_finite() {
            return None;
        }
        let raw = h.level_dbfs - self.db;
        self.floor.add(raw, FLOOR_TICKS);
        let floor = self.floor.quantile(FLOOR_QUANTILE)?;
        if h.pitched {
            self.voiced_at = Some(now_s);
            if !h.synth && raw >= floor + OVER_FLOOR_DB {
                self.voice.add(raw, VOICE_READINGS);
            }
            return None;
        }
        if !self.knows_the_voice() || self.voiced_at.is_some_and(|t| now_s - t < QUIET_S) {
            return None;
        }
        // Half a dB up: a bin is named by its foot.
        let loud = self.voice.quantile(LOUD_QUANTILE)? + 0.5;
        let room = (gate_dbfs - FLOOR_UNDER_GATE_DB - floor).max(0.0);
        let want = (LOUD_DBFS - loud).clamp(MOST_DB[0], MOST_DB[1]).min(room).round();
        let by = want - self.db;
        if by.abs() < SLACK_DB {
            return None;
        }
        self.db = want;
        Some(by)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE: f64 = -54.0;

    /// Seconds of 0.7 s notes and 0.3 s gaps at these levels from the mic, then the trim.
    fn sung(t: &mut InputTrim, from_s: f64, seconds: f64, voice: f64, room: f64, synth: bool) -> f64 {
        for k in 0..(seconds * 100.0) as usize {
            let now = from_s + k as f64 / 100.0;
            let on = k % 100 < 70;
            let raw = if on { voice } else { room };
            t.hear(now, Heard { level_dbfs: raw + t.db(), pitched: on, synth }, GATE);
        }
        t.db()
    }

    /// A voice the gate would never open for is brought to where the gates expect one, inside 6 s
    /// of singing, and a voice already there is left alone. Seen failing with under-gate readings
    /// not counted.
    #[test]
    fn a_quiet_voice_is_brought_to_the_gates_and_a_usual_one_left_alone() {
        assert_eq!(sung(&mut InputTrim::default(), 0.0, 6.0, -56.0, -90.0, false), 24.0);
        assert_eq!(sung(&mut InputTrim::default(), 0.0, 60.0, -27.0, -80.0, false), 0.0);
        assert_eq!(sung(&mut InputTrim::default(), 0.0, 6.0, -10.0, -80.0, false), 0.0);
    }

    /// A louder singer on the same mic takes the trim over within a minute.
    #[test]
    fn the_next_singer_takes_over() {
        let mut t = InputTrim::default();
        assert_eq!(sung(&mut t, 0.0, 120.0, -46.0, -90.0, false), 22.0);
        let after = sung(&mut t, 120.0, 60.0, -24.0, -90.0, false);
        assert!(after.abs() < SLACK_DB, "{after}");
    }

    /// The room is never lifted to the gate; a steady pitched hum and the synth's own sound
    /// teach it nothing.
    #[test]
    fn the_room_a_hum_and_the_synth_move_nothing_past_the_gate() {
        let db = sung(&mut InputTrim::default(), 0.0, 20.0, -46.0, -70.0, false);
        assert!((1.0..=GATE - FLOOR_UNDER_GATE_DB + 70.0).contains(&db), "{db}");
        assert_eq!(sung(&mut InputTrim::default(), 0.0, 60.0, -46.0, -90.0, true), 0.0);
        let mut hum = InputTrim::default();
        (0..6000).for_each(|k| {
            hum.hear(f64::from(k) / 100.0, Heard { level_dbfs: -60.0, pitched: k % 50 != 0, synth: false }, GATE);
        });
        assert_eq!(hum.db(), 0.0);
    }

    /// The trim waits for the note to end.
    #[test]
    fn it_never_moves_while_a_voice_sounds() {
        let mut t = InputTrim::default();
        sung(&mut t, 0.0, 1.0, -120.0, -90.0, true);
        for k in 0..2000 {
            let h = Heard { level_dbfs: -46.0, pitched: true, synth: false };
            assert_eq!(t.hear(1.0 + f64::from(k) / 100.0, h, GATE), None);
        }
        assert_eq!(t.db(), 0.0);
    }
}
