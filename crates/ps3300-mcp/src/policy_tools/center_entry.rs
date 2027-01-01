//! Saved speech only. Hold two already analysed frames locally so the
//! worker can flush FINE on a separate tick before a confirmed onset.
//! Nothing here owns a key or has access to the port. Drop the queue on
//! any stop. Only the existing restorable write acquires note ownership.
use super::{CcTarget, Duration, Instant, PolicySpec, cc, panel, policy};
use policy::{NoteEvent, Write};
use rmcp::schemars;

const CENTER: CcTarget = CcTarget::Panel(1);
const FINE: u8 = panel::SG_FINE;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    /// Same two-frame buffer, original command order.
    Control,
    /// Stage CENTER fine tuning two turns before the original attack.
    Aligned,
    /// Stage fine tuning, then advance CENTER one turn relative to LEFT.
    Early,
}

pub(super) fn supported(spec: &PolicySpec) -> bool {
    serde_json::from_str::<PolicySpec>(include_str!(
        "../../../../scripts/measure/probes/vowel-tracking.json"
    ))
    .is_ok_and(|reference| *spec == reference)
}

#[derive(Default)]
pub(super) struct Frame {
    pub writes: Vec<Write>,
    pub notes: Vec<NoteEvent>,
    pub sample_at: Option<Instant>,
    pub decided: Option<Instant>,
    pub staged_sample: Option<Instant>,
    pub pending: bool,
    pub voiced: bool,
    pub held: bool,
    pub read: u64,
    pub end: u64,
    pub(super) gain: u8,
    pub(super) verify: Option<(u8, Instant)>,
}

impl Frame {
    fn fine(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
        self.writes
            .iter()
            .enumerate()
            .filter(|(_, w)| w.target == CENTER && w.cc == FINE)
            .map(|(index, w)| (index, w.value))
    }

    fn silent_center(&self) -> bool {
        !self.held && !self.notes.iter().any(|n| n.panel == 1)
    }
}

#[derive(Default, serde::Serialize)]
pub(super) struct Summary {
    pub staged: u64,
    pub deadline_advances: u64,
    pub advanced: u64,
    pub checked: u64,
    pub admitted_starts: u64,
    pub first: Vec<(u64, u8, u8)>,
}

pub(super) struct Buffer {
    mode: Entry,
    // The destination and intervening turns, always in source order.
    older: Frame,
    prior: Frame,
    quiet: u32,
    pub held: [u128; 3],
    pub summary: Summary,
}

impl Buffer {
    pub fn new(mode: Entry) -> Self {
        Self {
            mode,
            older: Frame::default(),
            prior: Frame::default(),
            quiet: 0,
            held: [0; 3],
            summary: Summary::default(),
        }
    }

    pub fn pending_notes(&self) -> bool {
        !self.older.notes.is_empty() || !self.prior.notes.is_empty()
    }

    pub fn pending_controls(&self) -> usize {
        self.older.writes.len() + self.prior.writes.len()
    }

    /// Only consider an actual pending output. A previous controller on the
    /// same lane must have cleared first. FINE can also be added during next().
    pub fn pending_decision(&self, waiting: &[super::Waiting]) -> Option<Instant> {
        let pending = &self.older;
        if (pending.notes.is_empty() && pending.writes.is_empty())
            || waiting.iter().any(|&(target, cc, ..)| {
                (target == CENTER && cc == FINE)
                    || pending.writes.iter().any(|w| w.target == target && w.cc == cc)
            })
        {
            return None;
        }
        pending.decided
    }

    pub fn next(
        &mut self,
        mut current: Frame,
        now: Instant,
        fine: u8,
        sent: impl FnOnce() -> Option<(u8, Instant)>,
    ) -> Result<Frame, &'static str> {
        current.gain = current
            .writes
            .iter()
            .rev()
            .find(|w| w.target == CcTarget::Mixer && w.cc == cc::mixer::CH_VOLUME[1])
            .map_or(self.prior.gain, |w| w.value);
        let mut out = std::mem::take(&mut self.older);
        if let Some((expected, since)) = out.verify {
            if fine != expected
                || !sent().is_some_and(|(v, at)| v == expected && at >= since && at <= now)
            {
                return Err("CENTER fine tuning had no matching flush before the attack");
            }
            self.summary.checked += 1;
        }
        // The two source steps must each be fresh and approximately one
        // turn apart (48 kHz). Never advance a retrigger, legato or a key
        // that the runner had not actually decided to start.
        let fresh = |a: u64, b: u64| (240..=720).contains(&b.saturating_sub(a));
        let first_fine = current.fine().next();
        if self.mode != Entry::Control
            && self.quiet >= 3
            && out.silent_center()
            && self.prior.silent_center()
            && self.prior.pending
            && self.prior.voiced
            && current.voiced
            && self.prior.gain > 0
            && current.gain > 0
            && fresh(out.end, self.prior.end)
            && fresh(self.prior.end, current.end)
            && out.fine().next().is_none()
            && self.prior.fine().next().is_none()
            && let Some((i, n)) = current
                .notes
                .iter()
                .copied()
                .enumerate()
                .find(|(_, n)| n.panel == 1 && n.velocity > 0)
            && current.notes.iter().filter(|e| e.panel == 1).count() == 1
            && current
                .notes
                .iter()
                .any(|e| e.panel == 0 && e.note == n.note && e.velocity > 0)
            && let Some((j, value)) = first_fine
            && value != fine
            && current.fine().count() == 1
            && current
                .writes
                .iter()
                .any(|w| w.target == CcTarget::Panel(0) && w.cc == FINE && w.value == value)
        {
            out.writes.push(current.writes.remove(j));
            out.staged_sample = current.sample_at;
            self.summary.staged += 1;
            if self.summary.first.len() < 32 {
                self.summary.first.push((current.read, n.note, value));
            }
            let check = Some((value, now));
            if self.mode == Entry::Early {
                self.prior.notes.push(current.notes.remove(i));
                self.prior.verify = check;
                self.summary.advanced += 1;
            } else {
                current.verify = check;
            }
        }
        // Note receipts belong to dispatch, while the runner is two reads
        // ahead. Retain the held set even outside the detailed trace window.
        for note in &out.notes {
            let mask = 1u128 << note.note;
            let held = &mut self.held[usize::from(note.panel)];
            if note.velocity == 0 {
                *held &= !mask;
            } else {
                *held |= mask;
            }
        }
        self.quiet = if out.read != 0 && out.silent_center() {
            self.quiet.saturating_add(1)
        } else {
            0
        };
        self.older = std::mem::replace(&mut self.prior, current);
        Ok(out)
    }
}

pub(super) fn fresh_write(age: Duration) -> bool {
    // Two turns of intentional delay. Refuse a whole extra turn.
    age < super::tick() * 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_requires_a_decision_and_a_free_lane() {
        let at = Instant::now();
        let mut b = Buffer::new(Entry::Aligned);
        b.older.decided = Some(at);
        assert_eq!(b.pending_decision(&[]), None);
        let target = CcTarget::Panel(0);
        b.older.writes.push(Write {
            target,
            cc: FINE,
            value: 12,
        });
        assert_eq!(b.pending_decision(&[]), Some(at));
        for lane in [target, CENTER] {
            assert_eq!(b.pending_decision(&[(lane, FINE, 3, at, None)]), None);
        }
        b.older.decided = None;
        assert_eq!(b.pending_decision(&[]), None);
    }

    fn input(i: u64) -> Frame {
        let note = |panel| NoteEvent {
            panel,
            note: 68,
            velocity: if i == 9 { 0 } else { 64 },
        };
        let fine = |panel| Write {
            target: CcTarget::Panel(panel),
            cc: FINE,
            value: 73,
        };
        let mut frame = Frame {
            read: i,
            end: 480 * i,
            voiced: true,
            pending: i == 5,
            held: (6..9).contains(&i),
            ..Default::default()
        };
        if i == 5 {
            frame.writes.push(Write {
                target: CcTarget::Mixer,
                cc: 23,
                value: 22,
            });
        }
        if i == 6 {
            frame.writes.extend([fine(0), fine(1)]);
        }
        if i == 6 || i == 9 {
            frame.notes.extend([note(0), note(1)]);
        }
        frame
    }

    #[test]
    fn center_entry_moves_only_the_confirmed_attack_and_its_tuning() {
        let start = Instant::now();
        for (mode, fine, key) in [
            (Entry::Control, 8, 8),
            (Entry::Aligned, 6, 8),
            (Entry::Early, 6, 7),
        ] {
            let mut buffer = Buffer::new(mode);
            let mut notes = Vec::new();
            let mut pitch = Vec::new();
            for i in 1..=11 {
                let now = start + Duration::from_millis(i * 10);
                let out = buffer
                    .next(input(i), now, if i > 6 { 73 } else { 64 }, || {
                        Some((73, start + Duration::from_millis(65)))
                    })
                    .unwrap();
                for n in out.notes {
                    notes.push((n.panel, i, n.velocity));
                }
                for w in out.writes.iter().filter(|w| w.cc == FINE) {
                    pitch.push((w.target, i, w.value));
                }
                assert_eq!(buffer.held[1] != 0, (key..11).contains(&i));
            }
            assert!(!buffer.pending_notes());
            assert_eq!(buffer.held, [0; 3]);
            for (p, at) in [(0, 8), (1, key)] {
                assert_eq!(
                    notes
                        .iter()
                        .copied()
                        .filter(|n| n.0 == p)
                        .collect::<Vec<_>>(),
                    [(p, at, 64), (p, 11, 0)]
                );
            }
            assert_eq!(pitch.len(), 2);
            assert!(pitch.contains(&(CENTER, fine, 73)));
            assert!(pitch.contains(&(CcTarget::Panel(0), 8, 73)));
        }
    }

    #[test]
    fn center_entry_does_not_invent_pitch_or_displace_a_recent_owner() {
        for fault in 0..8 {
            let mut b = Buffer::new(Entry::Early);
            let mut at = Vec::new();
            for i in 1..=8 {
                let mut r = input(i);
                match (fault, i) {
                    (0, 5) => r.pending = false,
                    (1, 5) => r.voiced = false,
                    (2, 6) => r.voiced = false,
                    (3, 5) => r.writes.clear(),
                    (4, 6) => r.end += 480,
                    (5, 2) => r.held = true,
                    (6, 5) => r.writes.push(input(6).writes[1]),
                    (7, 6) => r.writes[0].value = 71,
                    _ => {}
                }
                let out = b
                    .next(r, Instant::now(), 64, || panic!("no staged attack"))
                    .unwrap();
                if out.notes.iter().any(|n| n.panel == 1) {
                    at.push(i);
                }
            }
            assert_eq!(at, [8]);
            assert_eq!(b.summary.staged, 0);
        }
    }

    #[test]
    fn center_entry_abandons_missing_replaced_and_old_writes() {
        let t = Instant::now();
        for (dial, seen) in [
            (73, None),
            (73, Some((73, t - Duration::from_micros(1)))),
            (73, Some((72, t))),
            (74, Some((73, t))),
        ] {
            let mut b = Buffer::new(Entry::Early);
            for i in 1..=6 {
                assert!(b.next(input(i), t, 64, || None).unwrap().notes.is_empty());
            }
            assert!(b.pending_notes());
            assert!(b.next(input(7), t, dial, || seen).is_err());
            assert_eq!(b.held, [0; 3]);
        }
        assert!(fresh_write(Duration::from_millis(29)));
        assert!(!fresh_write(Duration::from_millis(30)));
    }
}
