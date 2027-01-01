//! Makes the vowel table Match starts from, and scores one table against another.
//!
//! The model and the search are Match's own, in the parent module. What is here takes envelopes and
//! gives rows; `tests/vowel_table.rs` in ps3300-mcp reads the recordings and writes the file.
//!
//! 1. **Solve** (`settled_row`). Match's search runs on one envelope from each of the fixed `STARTS`
//!    until it stands still, and the nearest answer is kept. No start comes from an earlier table.
//! 2. **Round** (`Row`). Resonators and cutoffs go to whole CCs, volumes to tenths of a dB under
//!    the loudest panel of the row. The model adds the panels' powers, so their order is free: the
//!    loudest goes on LEFT and the quietest on RIGHT.
//! 3. **Thin** (`thin`). Rows are picked one at a time. Each pick is the one that brings the summed
//!    square of the distance from every envelope to its nearest picked row down the most, and of
//!    equal picks the first. The square keeps a row for a rare sound that is far from the rest.
//!    Nothing is drawn at random.
//!
//! The same envelopes give the same bytes on one machine. Another processor or maths library may
//! round a logarithm the other way, which can move a number by one.

use super::{Deeper, ENVELOPE_POINTS, Envelope, HIGH, JUMP_DB, KNOBS, LOW, Matched, PER_PANEL, VOWELS, VoiceMatch, Vowel, rms, shape, together, panels, vowel_of};

/// One line of the table: for each panel reso_1 to reso_3 and cutoff as CCs, and the volume in
/// tenths of a dB.
pub type Row = [i32; KNOBS];

/// Where every solve starts. The three panels differ in each: from three equal panels the search
/// would move all three alike and never part them. The first three deal nine evenly spaced
/// resonators out in turn, the last three give each panel three neighbours; within a group the
/// cutoffs change places.
const STARTS: [Row; 6] = [
    [28, 61, 94, 60, -60, 39, 72, 105, 85, -60, 50, 83, 116, 110, -60],
    [28, 61, 94, 85, -60, 39, 72, 105, 110, -60, 50, 83, 116, 60, -60],
    [28, 61, 94, 110, -60, 39, 72, 105, 60, -60, 50, 83, 116, 85, -60],
    [28, 39, 50, 60, -60, 61, 72, 83, 85, -60, 94, 105, 116, 110, -60],
    [28, 39, 50, 85, -60, 61, 72, 83, 110, -60, 94, 105, 116, 60, -60],
    [28, 39, 50, 110, -60, 61, 72, 83, 60, -60, 94, 105, 116, 85, -60],
];
/// The search stands still when `STILL_TICKS` ticks bring it less than `STILL_DB` nearer. It is
/// stopped at `MOST_TICKS` in any case.
const STILL_TICKS: usize = 20;
const STILL_DB: f64 = 0.001;
const MOST_TICKS: usize = 4000;

/// A table of solved vowels to search from, beside the one in the tree.
pub struct Table(Vec<Vowel>);

impl Table {
    pub fn new(rows: &[Row]) -> Self {
        Self(rows.iter().map(vowel_of).collect())
    }
}

/// The table in the tree, as its file has it.
pub fn file_in_the_tree() -> &'static str {
    VOWELS
}

/// The rows of a table's file.
pub fn read(json: &str) -> Result<Vec<Row>, String> {
    serde_json::from_str(json).map_err(|e| e.to_string())
}

/// The file of `rows`, one to a line.
pub fn write(rows: &[Row]) -> String {
    let lines: Vec<String> = rows.iter().map(|r| format!("  [{}]", r.map(|v| v.to_string()).join(", "))).collect();
    format!("[\n{}\n]\n", lines.join(",\n"))
}

/// `search` run on `voice` until it stands still; the distance it ends at, dB.
fn settle(search: &mut VoiceMatch, voice: &Envelope, from: &[Vowel]) -> f64 {
    let mut was = f64::MAX;
    for _ in 0..MOST_TICKS / STILL_TICKS {
        (0..STILL_TICKS).for_each(|_| search.follow_from(voice, from));
        let now = search.found.map_or(f64::MAX, |f| f.error_db);
        if was - now < STILL_DB {
            return now;
        }
        was = now;
    }
    was
}

fn row_of(m: &Matched) -> Row {
    let cc = |k: usize, v: f64| (v.clamp(LOW[k], HIGH[k]) * 127.0).round() as i32;
    let mut panels: [[i32; PER_PANEL]; 3] = std::array::from_fn(|p| {
        let [a, b, c] = std::array::from_fn(|k| cc(k, m.reso[p][k]));
        [a, b, c, cc(4, m.cutoff[p]), (m.under_db[p].max(LOW[3]) * 10.0).round() as i32]
    });
    // A stable sort: panels equally loud keep the order the search left them in.
    panels.sort_by_key(|p| -p[4]);
    std::array::from_fn(|i| panels[i / PER_PANEL][i % PER_PANEL])
}

/// The settings nearest `voice` as a row; None for an envelope that is not finite.
pub fn settled_row(voice: &Envelope) -> Option<Row> {
    let mut best: Option<(f64, Matched)> = None;
    for start in &STARTS {
        let mut search = VoiceMatch::default();
        let error = settle(&mut search, voice, &[vowel_of(start)]);
        if let Some(found) = search.found.filter(|_| best.as_ref().is_none_or(|b| error < b.0)) {
            best = Some((error, found));
        }
    }
    best.map(|(_, m)| row_of(&m))
}

/// `voice` as Match looks for it on a push of `push`, 0 to 1: its spectrum moved down (`Deeper`).
pub fn pushed(voice: &Envelope, push: f64) -> Envelope {
    Deeper { last: Some(*voice), ..Deeper::default() }.target(push).unwrap_or(*voice)
}

/// At most `keep` of `rows`, for the least squared distance from `voices` to the nearest of them
/// (the module's step 3). No row is kept twice.
pub fn thin(voices: &[Envelope], rows: &[Row], keep: usize) -> Vec<Row> {
    let voices: Vec<[f64; ENVELOPE_POINTS]> = voices.iter().map(|v| shape(v.map(f64::from))).collect();
    let shapes: Vec<_> = rows.iter().map(|r| vowel_of(r).1).collect();
    let mut nearest = vec![f64::MAX; voices.len()];
    let mut kept: Vec<Row> = Vec::new();
    while kept.len() < keep {
        let left = |s: &[f64; ENVELOPE_POINTS]| voices.iter().zip(&nearest).map(|(v, n)| rms(v, s).min(*n).powi(2)).sum::<f64>();
        let mut best: Option<(f64, usize)> = None;
        for (i, s) in shapes.iter().enumerate().filter(|(i, _)| !kept.contains(&rows[*i])) {
            let sum = left(s);
            if best.is_none_or(|b| sum < b.0) {
                best = Some((sum, i));
            }
        }
        let Some((_, i)) = best else { break };
        nearest.iter_mut().zip(&voices).for_each(|(n, v)| *n = rms(v, &shapes[i]).min(*n));
        kept.push(rows[i]);
    }
    kept
}

/// How far `voice` stands from `table`, dB: from the shape of its nearest row, from Match's answer
/// one tick after starting there, and from the answer once it stands still.
pub fn distances(table: &Table, voice: &Envelope) -> [f64; 3] {
    let heard = shape(voice.map(f64::from));
    let nearest = table.0.iter().map(|row| rms(&row.1, &heard)).fold(f64::MAX, f64::min);
    let mut search = VoiceMatch::default();
    search.follow_from(voice, &table.0);
    let tick = search.found.map_or(f64::MAX, |f| f.error_db);
    [nearest, tick, settle(&mut search, voice, &table.0)]
}

/// The shape of Match's answer to `voice` from `table`, once it stands still.
pub fn answer(table: &Table, voice: &Envelope) -> Envelope {
    let mut search = VoiceMatch::default();
    settle(&mut search, voice, &table.0);
    search.heard.map_or([0.0; ENVELOPE_POINTS], |(_, sound)| sound.map(|v| v as f32))
}

/// Match following a voice from a table that need not be the one in the tree.
#[derive(Default)]
pub struct Follower(VoiceMatch);

/// One tick of a `Follower`.
pub struct Followed {
    /// The answer's distance from the voice, dB.
    pub error_db: f64,
    /// A solved vowel took over from the last settings.
    pub jumped: bool,
    /// How far each of the nine resonators moved, CCs.
    pub moved: [f64; 9],
}

impl Follower {
    /// One tick toward `voice`; None on the first, which has nothing to move from.
    pub fn tick(&mut self, table: &Table, voice: &Envelope) -> Option<Followed> {
        let was = self.0.at.zip(self.0.found);
        self.0.follow_from(voice, &table.0);
        let (at, was) = was?;
        let heard = shape(voice.map(f64::from));
        let nearest = table.0.iter().map(|row| rms(&row.1, &heard)).fold(f64::MAX, f64::min);
        let found = self.0.found?;
        Some(Followed {
            error_db: found.error_db,
            jumped: rms(&together(&panels(&at)), &heard) > nearest + JUMP_DB,
            moved: std::array::from_fn(|i| 127.0 * (found.reso[i / 3][i % 3] - was.reso[i / 3][i % 3]).abs()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table in the tree: 96 rows, each number inside the model's range, no two rows alike, and
    /// the file as `write` lays it out.
    #[test]
    fn the_table_holds_96_different_rows_in_range() {
        let rows = read(file_in_the_tree()).unwrap();
        assert_eq!(rows.len(), 96);
        for (i, row) in rows.iter().enumerate() {
            for (k, v) in row.iter().enumerate() {
                let (knob, unit) = [(0, 127.0), (1, 127.0), (2, 127.0), (4, 127.0), (3, 10.0)][k % 5];
                // Rounding may step half a unit over an end.
                let (low, high) = (LOW[knob] * unit - 0.5, HIGH[knob] * unit + 0.5);
                assert!((low..=high).contains(&f64::from(*v)), "row {i}, number {k}: {v} is outside {low} to {high}");
            }
            assert!(!rows[..i].contains(row), "row {i} is there twice: {row:?}");
        }
        assert_eq!(write(&rows), file_in_the_tree());
    }

    /// Of three groups of voices the thinning keeps the middle of each and not the row beside one,
    /// and it does not keep a row twice.
    #[test]
    fn thinning_keeps_the_middle_of_each_group() {
        let near = |row: &Row, by: f32| -> Envelope {
            let s = vowel_of(row).1;
            std::array::from_fn(|i| s[i] as f32 + if i % 2 == 0 { by } else { -by })
        };
        let (a, b, c) = (STARTS[0], STARTS[4], [90, 95, 100, 120, 0, 90, 95, 100, 120, 0, 90, 95, 100, 120, 0]);
        let mut off = a;
        off[3] += 12;
        let rows = [off, b, a, a, c];
        // Most voices are of the first group: the first pick has to serve all three, and with few of
        // them the row beside the middle would lie better between the groups.
        let mut voices: Vec<Envelope> = [-0.2, 0.0, 0.1, 0.2].map(|by| near(&a, by)).repeat(10);
        voices.extend([0.0, 0.2].map(|by| near(&b, by)));
        voices.push(near(&c, 0.1));
        let mut kept = thin(&voices, &rows, 3);
        kept.sort();
        let mut want = [a, b, c];
        want.sort();
        assert_eq!(kept, want);
        assert_eq!(thin(&voices, &rows, 9).len(), 4, "a row that is there twice is kept once");
        assert_eq!(thin(&voices, &rows, 3), thin(&voices, &rows, 3));
    }

    /// A sound the synth can make is found from the fixed starts within 1 dB, rounding and all, which
    /// is nearer than the model itself stands to the synth.
    #[test]
    fn a_solve_finds_a_sound_the_model_can_make() {
        let made = [40, 70, 100, 100, 0, 55, 80, 90, 75, -50, 35, 60, 110, 120, -120];
        let voice: Envelope = vowel_of(&made).1.map(|v| v as f32);
        let row = settled_row(&voice).unwrap();
        let error = rms(&vowel_of(&row).1, &shape(voice.map(f64::from)));
        assert!(error < 1.0, "{error:.2} dB off");
        // A sound led by the last panel comes back with its loudest on the first.
        let last_leads = [50, 80, 100, 60, -200, 45, 60, 90, 80, -100, 30, 70, 95, 115, 0];
        let row = settled_row(&vowel_of(&last_leads).1.map(|v| v as f32)).unwrap();
        assert!(row[4] == 0 && row[4] >= row[9] && row[9] >= row[14], "the loudest panel is not first: {row:?}");
        assert_eq!(settled_row(&[f32::NAN; ENVELOPE_POINTS]), None);
    }
}
