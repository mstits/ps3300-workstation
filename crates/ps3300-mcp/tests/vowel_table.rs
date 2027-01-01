//! Makes the 96 vowels Match starts from out of VocalSet's recordings, and scores a table on singers
//! it was not made from. Run by hand: nothing is played, and each test says so and stops when
//! `PS3300_VOCALSET_FULL`, the path of VocalSet's `FULL` folder, is not set.
//!
//! ```text
//! export PS3300_VOCALSET_FULL="/path/to/VocalSet_Audio/FULL"
//! cargo test --release -p ps3300-mcp --test vowel_table -- --ignored --nocapture <test>
//! ```
//!
//! - `write_the_vowel_table`: solves the table and writes it to the path in `PS3300_VOWELS_OUT`. For
//!   the one in the tree that is `crates/ps3300-core/src/voice_match_vowels.json`, by its full path.
//! - `the_solver_makes_the_table_in_the_tree`: solves it again and compares every byte.
//! - `score_on_the_held_out_singers`: how near the table in the tree brings Match to the singers kept
//!   back, and how much the knobs move. `PS3300_VOWELS_OTHER` names a second table to score beside it.
//! - `write_the_held_out_vowels`: writes the mean envelope of each vowel of each singer kept back to
//!   the path in `PS3300_HELD_OUT_OUT`. The one in the tree is
//!   `crates/ps3300-core/src/voice_match/held_out_vowels.json`, which the test of a push reads.
//! - `the_recordings_give_the_held_out_vowels_in_the_tree`: makes that again and compares every byte.
//!
//! How the table is made:
//!
//! 1. **Files.** VocalSet has a folder a singer, a kind of exercise and a style. Taken are the long
//!    tones sung straight, forte and pp, and the scales and arpeggios sung straight, slow forte and
//!    slow piano (`PLAIN`): held vowels in a plain voice, loud and soft, low and high. Left out are
//!    vibrato, belt, breath, fry, trills and inhaled singing, whose spectrum is the style's as much as
//!    the vowel's; the fast runs, whose notes are short; and the songs and speech. A file counts when
//!    its name ends in one of the five vowels, as `_a.wav`. Paths are read in sorted order.
//! 2. **Singers.** Rows come from the odd-numbered singers (female1, male3 and so on). The
//!    even-numbered ones are only scored.
//! 3. **Notes.** A take is lifted to a -6 dBFS peak and read every 10 ms by the live reader Match
//!    uses. A note is a run of at least `NOTE_TICKS` pitched readings, each within `NOTE_SEMITONES` of
//!    the mean of the run so far. Its envelope is the mean, in dB at each point, of the readings in
//!    the middle half of the run, clear of the glide in and the release.
//! 4. **Pushes.** Each envelope is taken a second time as Match looks for it on a full push, its
//!    spectrum moved down. A push starts from the same table, and one made without them was further
//!    from pushed notes than from plain ones.
//! 5. **Solve, round and thin.** `ps3300_core::voice_match::solve` says how. Every envelope gives one
//!    row, and the 96 that serve all the envelopes best are kept.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use ps3300_audio::voice::LiveVoice;
use ps3300_audio::wav;
use ps3300_core::voice_match::reference::distance;
use ps3300_core::voice_match::solve::{self, Follower, Row, Table};
use ps3300_core::voice_match::{ENVELOPE_POINTS, Envelope};

const PLAIN: [(&str, [&str; 3]); 3] = [
    ("long_tones", ["straight", "forte", "pp"]),
    ("scales", ["straight", "slow_forte", "slow_piano"]),
    ("arpeggios", ["straight", "slow_forte", "slow_piano"]),
];
/// What the table is not made from and Match hears all the same: scored, never solved.
const OTHERWISE: [(&str, &[&str]); 3] = [
    ("songs", &["excerpts/straight"]),
    ("speech", &["excerpts/spoken"]),
    ("other styles", &["scales/vibrato", "scales/belt", "scales/breathy", "scales/fast_forte"]),
];
const VOWELS: [&str; 5] = ["_a.wav", "_e.wav", "_i.wav", "_o.wav", "_u.wav"];
const KEEP: usize = 96;
const GATE_DBFS: f32 = -45.0;
const NOTE_TICKS: usize = 20;
const NOTE_SEMITONES: f32 = 0.5;
const THREADS: usize = 6;

/// VocalSet's `FULL` folder; None, and a line saying so, when it is not given.
fn full() -> Option<PathBuf> {
    let dir = std::env::var_os("PS3300_VOCALSET_FULL").map(PathBuf::from);
    if dir.is_none() {
        eprintln!("skipped: PS3300_VOCALSET_FULL is not set to VocalSet's FULL folder");
    }
    dir
}

/// The files in `dir` in sorted order, by name.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| !n.starts_with('.')).collect();
    names.sort();
    names
}

/// The singers whose number is odd, or even.
fn singers(full: &Path, odd: bool) -> Vec<PathBuf> {
    let number = |n: &str| n.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<u32>().ok();
    names(full).iter().filter(|n| number(n).is_some_and(|n| (n % 2 == 1) == odd)).map(|n| full.join(n)).collect()
}

/// The plainly sung vowels of `singers` (the module's step 1).
fn plain_files(singers: &[PathBuf]) -> Vec<PathBuf> {
    let folders = singers.iter().flat_map(|s| PLAIN.iter().flat_map(move |(kind, styles)| styles.iter().map(move |style| s.join(kind).join(style))));
    folders.filter(|d| d.is_dir()).flat_map(|d| names(&d).into_iter().filter(|n| VOWELS.iter().any(|v| n.ends_with(v))).map(move |n| d.join(n))).collect()
}

/// `read` of each item, on `THREADS` threads, in the items' order.
fn each<A: Sync, T: Send>(items: &[A], read: impl Fn(&A) -> T + Sync) -> Vec<T> {
    let (next, all) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..THREADS {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = items.get(i) else { break };
                    let got = read(item);
                    all.lock().unwrap().push((i, got));
                }
            });
        }
    });
    let mut all = all.into_inner().unwrap();
    all.sort_by_key(|a| a.0);
    all.into_iter().map(|a| a.1).collect()
}

/// One reading: the pitch and the envelope, where there is a pitch.
type Reading = Option<(f32, Envelope)>;

/// What Match hears of a take, every 10 ms.
fn readings(path: &Path) -> Vec<Reading> {
    let (mut x, sr) = wav::read_mono(path, None).unwrap();
    let peak = x.iter().fold(1e-9f32, |a, v| a.max(v.abs()));
    x.iter_mut().for_each(|v| *v *= 0.5 / peak);
    let reader = LiveVoice::new(sr, GATE_DBFS);
    let n = reader.window_len();
    (n..=x.len())
        .step_by(sr as usize / 100)
        .map(|end| {
            let f = reader.read(&x[end - n..end]);
            f.midi.zip(f.envelope_db)
        })
        .collect()
}

/// The envelope of each held note (the module's step 3).
fn notes(readings: &[Reading]) -> Vec<Envelope> {
    let mut out = Vec::new();
    let mut run: Vec<(f32, Envelope)> = Vec::new();
    let mut close = |run: &mut Vec<(f32, Envelope)>| {
        if run.len() >= NOTE_TICKS {
            let middle = &run[run.len() / 4..run.len() - run.len() / 4];
            out.push(std::array::from_fn(|i| (middle.iter().map(|r| f64::from(r.1[i])).sum::<f64>() / middle.len() as f64) as f32));
        }
        run.clear();
    };
    for r in readings {
        let Some((midi, envelope)) = r else {
            close(&mut run);
            continue;
        };
        let mean = run.iter().map(|r| r.0).sum::<f32>() / run.len().max(1) as f32;
        if !run.is_empty() && (midi - mean).abs() > NOTE_SEMITONES {
            close(&mut run);
        }
        run.push((*midi, *envelope));
    }
    close(&mut run);
    out
}

/// The table solved from the odd-numbered singers under `full`.
fn solved(full: &Path) -> Vec<Row> {
    let singers = singers(full, true);
    let files = plain_files(&singers);
    let mut voices: Vec<Envelope> = each(&files, |f| notes(&readings(f))).into_iter().flatten().collect();
    eprintln!("{} singers, {} files, {} notes", singers.len(), files.len(), voices.len());
    voices.extend(voices.iter().map(|v| solve::pushed(v, 1.0)).collect::<Vec<_>>());
    let rows: Vec<Row> = each(&voices, |v| solve::settled_row(v).expect("a reading is finite"));
    solve::thin(&voices, &rows, KEEP)
}

#[test]
#[ignore = "needs VocalSet"]
fn write_the_vowel_table() {
    let Some(full) = full() else { return };
    let Some(out) = std::env::var_os("PS3300_VOWELS_OUT") else {
        eprintln!("skipped: PS3300_VOWELS_OUT does not say where to write");
        return;
    };
    std::fs::write(&out, solve::write(&solved(&full))).unwrap();
}

#[test]
#[ignore = "needs VocalSet"]
fn the_solver_makes_the_table_in_the_tree() {
    let Some(full) = full() else { return };
    let made = solve::write(&solved(&full));
    let differ = made.lines().zip(solve::file_in_the_tree().lines()).filter(|(a, b)| a != b).count();
    assert!(made == solve::file_in_the_tree(), "{differ} lines differ from the table in the tree");
}

/// The held-out singers' vowels in the tree.
const HELD_OUT: &str = include_str!("../../ps3300-core/src/voice_match/held_out_vowels.json");

/// The file of the held-out singers' vowels: each singer's five, each the mean of its notes (the
/// module's step 3) in dB at each point, to a hundredth.
fn held_out(full: &Path) -> String {
    let mut out = String::from("{\n  \"source\": \"VocalSet 1.2 by Julia Wilkins, Prem Seetharaman, Alison Wahl and Bryan Pardo, https://doi.org/10.5281/zenodo.1442513\",\n");
    out += "  \"licence\": \"CC BY 4.0, https://creativecommons.org/licenses/by/4.0/\",\n";
    out += "  \"changed\": \"The nine even-numbered singers by the data set's own ids, plain long tones, scales and arpeggios. Each db is the mean over the singer's held notes on that vowel of the spectral envelope Match reads, 28 points from 200 to 7000 Hz. Made by held_out in crates/ps3300-mcp/tests/vowel_table.rs\",\n";
    out += "  \"singers\": {\n";
    let singers = singers(full, false);
    let lines: Vec<String> = singers
        .iter()
        .map(|singer| {
            let files = plain_files(std::slice::from_ref(singer));
            let vowels: Vec<String> = VOWELS
                .iter()
                .map(|vowel| {
                    let files: Vec<&PathBuf> = files.iter().filter(|f| f.to_string_lossy().ends_with(vowel)).collect();
                    let notes: Vec<Envelope> = each(&files, |f| notes(&readings(f))).into_iter().flatten().collect();
                    assert!(!notes.is_empty(), "{singer:?} holds no note on {vowel}");
                    let db: [String; ENVELOPE_POINTS] =
                        std::array::from_fn(|i| format!("{:.2}", notes.iter().map(|n| f64::from(n[i])).sum::<f64>() / notes.len() as f64));
                    format!("      \"{}\": {{\"notes\": {}, \"db\": [{}]}}", &vowel[1..2], notes.len(), db.join(", "))
                })
                .collect();
            format!("    \"{}\": {{\n{}\n    }}", singer.file_name().unwrap().to_string_lossy(), vowels.join(",\n"))
        })
        .collect();
    out + &lines.join(",\n") + "\n  }\n}\n"
}

#[test]
#[ignore = "needs VocalSet"]
fn write_the_held_out_vowels() {
    let Some(full) = full() else { return };
    let Some(out) = std::env::var_os("PS3300_HELD_OUT_OUT") else {
        eprintln!("skipped: PS3300_HELD_OUT_OUT does not say where to write");
        return;
    };
    std::fs::write(&out, held_out(&full)).unwrap();
}

/// Seen failing with one number of the file changed.
#[test]
#[ignore = "needs VocalSet"]
fn the_recordings_give_the_held_out_vowels_in_the_tree() {
    let Some(full) = full() else { return };
    let made = held_out(&full);
    let differ = made.lines().zip(HELD_OUT.lines()).filter(|(a, b)| a != b).count();
    assert!(made == HELD_OUT, "{differ} lines differ from the file in the tree");
}

/// The mean, the median and the mean of the worst tenth.
fn summary(mut x: Vec<f64>) -> String {
    x.sort_by(f64::total_cmp);
    let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
    format!("mean {:.2}, median {:.2}, worst tenth {:.2}", mean(&x), x[x.len() / 2], mean(&x[x.len() - x.len().div_ceil(10)..]))
}

/// The envelope's middle of weight: its points from the bottom, each by its power.
fn middle(db: &Envelope) -> f64 {
    let power = db.map(|db| 10f64.powf(f64::from(db) / 10.0));
    power.iter().enumerate().map(|(i, p)| i as f64 * p).sum::<f64>() / power.iter().sum::<f64>()
}

/// Match following every take from `table`, a tick each 10 ms.
fn score_moving(name: &str, takes: &[Vec<Reading>], table: &Table) {
    let ticks = each(takes, |take| {
        let mut m = Follower::default();
        take.iter().flatten().filter_map(|(_, e)| m.tick(table, e)).collect::<Vec<_>>()
    });
    let ticks: Vec<_> = ticks.into_iter().flatten().collect();
    let n = ticks.len() as f64;
    let share = |of: usize| 100.0 * of as f64 / n;
    let moved = ticks.iter().flat_map(|t| t.moved).sum::<f64>() / n / 9.0;
    let far = ticks.iter().filter(|t| t.moved.iter().sum::<f64>() / 9.0 > 10.0).count();
    eprintln!(
        "  {name}: {} ticks; a solved vowel takes over on {:.2}%; a resonator moves {moved:.2} CCs a tick, all nine over 10 on average on {:.2}%; error dB {}",
        ticks.len(),
        share(ticks.iter().filter(|t| t.jumped).count()),
        share(far),
        summary(ticks.iter().map(|t| t.error_db).collect())
    );
}

#[test]
#[ignore = "needs VocalSet"]
fn score_on_the_held_out_singers() {
    let Some(full) = full() else { return };
    let mut tables = vec![("in the tree".to_string(), solve::read(solve::file_in_the_tree()).unwrap())];
    if let Some(other) = std::env::var_os("PS3300_VOWELS_OTHER") {
        for path in std::env::split_paths(&other) {
            tables.push((path.file_name().unwrap().to_string_lossy().into(), solve::read(&std::fs::read_to_string(&path).unwrap()).unwrap()));
        }
    }
    let singers = singers(&full, false);
    let plain = each(&plain_files(&singers), |f| readings(f));
    let more = OTHERWISE.map(|(what, folders)| {
        let folders = singers.iter().flat_map(|s| folders.iter().map(move |f| s.join(f))).filter(|d| d.is_dir());
        let files: Vec<PathBuf> = folders.flat_map(|d| names(&d).into_iter().filter(|n| n.ends_with(".wav")).map(move |n| d.join(n))).collect();
        (what, each(&files, |f| readings(f)))
    });
    let voices: Vec<Envelope> = plain.iter().flat_map(|r| notes(r)).collect();
    let pushed: Vec<Envelope> = voices.iter().map(|v| solve::pushed(v, 1.0)).collect();
    let counts: String = more.iter().map(|(what, takes)| format!(", {} of {what}", takes.len())).collect();
    eprintln!("{} singers, {} plain takes with {} notes{counts}", singers.len(), plain.len(), voices.len());
    for (name, rows) in &tables {
        let table = Table::new(rows);
        eprintln!("{name}, {} rows", rows.len());
        for (kind, voices) in [("notes", &voices), ("notes pushed", &pushed)] {
            let far = each(voices, |v| solve::distances(&table, v));
            for (i, what) in ["nearest row", "after one tick", "settled"].into_iter().enumerate() {
                eprintln!("  {kind}, {what}: dB {}", summary(far.iter().map(|d| d[i]).collect()));
            }
        }
        // How far two sung notes' answers stand from each other, plain and pushed: each note against
        // the one half the list further on.
        let [plain_answers, pushed_answers] = [&voices, &pushed].map(|voices| each(voices, |v| solve::answer(&table, v)));
        let half = voices.len() / 2;
        let [rest, push] = [&plain_answers, &pushed_answers].map(|a| (0..half).map(|i| distance(a[i], a[i + half])).sum::<f64>() / half as f64);
        eprintln!("  two notes' answers stand {rest:.2} dB apart, {push:.2} pushed: {:.3} of it", push / rest);
        let down: Vec<f64> = plain_answers.iter().zip(&pushed_answers).map(|(a, b)| middle(a) - middle(b)).collect();
        let share = |least: f64| 100.0 * down.iter().filter(|d| **d > least).count() as f64 / down.len() as f64;
        eprintln!("  a push moves the answer's middle down by {}; by over 0 points on {:.1}%, over 1 on {:.1}%", summary(down.clone()), share(0.0), share(1.0));
        score_moving("plain takes", &plain, &table);
        more.iter().for_each(|(what, takes)| score_moving(what, takes, &table));
    }
}

/// Two held pitches with a glide between them give two notes, a short one gives none, and a note's
/// envelope is its middle's.
#[test]
fn a_note_is_a_held_pitch() {
    let at = |midi: f32, db: f32| Some((midi, [db; ENVELOPE_POINTS]));
    let mut take = vec![None; 5];
    take.extend((0..40).map(|i| at(60.0, if (10..30).contains(&i) { -20.0 } else { -50.0 })));
    take.extend((1..8).map(|i| at(60.0 + i as f32, -30.0)));
    take.extend(vec![at(68.0, -10.0); 30]);
    take.push(None);
    take.extend(vec![at(68.0, 0.0); NOTE_TICKS - 1]);
    let got: Vec<f32> = notes(&take).iter().map(|e| e[0]).collect();
    assert_eq!(got, [-20.0, -10.0]);
}
