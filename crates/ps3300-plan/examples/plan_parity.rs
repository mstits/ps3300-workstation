//! Whole plans and phrase files against the ones Python saved, clip by clip.
//!
//!     cargo run --release -p ps3300-plan --example plan_parity -- files PLANS PHRASES [OPTIONS]
//!     cargo run --release -p ps3300-plan --example plan_parity -- clips PLANS WAVS [OPTIONS]
//!     cargo run --release -p ps3300-plan --example plan_parity -- plans PLANS OTHERS [OPTIONS]
//!
//! PLANS holds the archives `tests/reference/stage_dump.py` wrote.
//!
//! * `files` runs no fit. From each of those plans it works out what follows Python's own fits, the
//!   power, the common gain and the mixer, and writes the phrase file. It lays that beside the one
//!   `tests/reference/phrase_dump.py` left in PHRASES, value by value, and hands it to the app's
//!   reader.
//! * `clips` plans each clip from its WAV file in WAVS with `phrase_of`, takes the time from the samples
//!   to the text of the phrase file, and says how far the plan lands from Python's.
//! * `plans` says the same of the archives in OTHERS: plans Python made of the same clips another
//!   time. A fit is a search, and a last bit can send it elsewhere, so this is how far the reference
//!   lands from itself.
//!
//! Options:
//!
//!     --clips A,B      only these clips
//!     --jobs N         clips planned side by side, for `clips` (1)
//!     --times N        how many times each clip is planned and timed, for `clips` (1)
//!     --out DIR        a folder to leave the phrase files in, for `clips`
//!     --table FILE     every figure of every clip and every place it differs in, as JSON
//!
//! A clip kept back for a listening test is never opened. All output goes to stderr.

#[path = "../tests/support/mod.rs"]
mod support;
#[path = "../tests/support/plans.rs"]
mod plans;
#[path = "../tests/support/beside.rs"]
mod beside;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use beside::{Beside, CONTROLS, Gap, Place, Tally, over};
use ps3300_core::phrase::Phrase;
use ps3300_plan::json::Value;
use ps3300_plan::laws::Laws;
use ps3300_plan::npy::Npz;
use ps3300_plan::{Clip, Stage, Words, json, phrase, phrase_of, plan};
use support::Reference;

/// Clips whose names start like this are kept unheard for a listening test.
const KEPT_BACK: [&str; 3] = ["held-", "h2-", "h3-"];

struct Options {
    what: String,
    plans: PathBuf,
    /// The phrase files, the clips or the other plans.
    beside: PathBuf,
    clips: Vec<String>,
    jobs: usize,
    times: usize,
    out: Option<PathBuf>,
    table: Option<PathBuf>,
}

fn options() -> Options {
    let mut words = std::env::args().skip(1);
    let mut next = |what: &str| words.next().unwrap_or_else(|| panic!("name {what}"));
    let what = next("files, clips or plans");
    let (plans, beside) = (PathBuf::from(next("the folder of saved plans")), PathBuf::from(next("the folder to lay beside them")));
    let mut found = Options { what, plans, beside, clips: Vec::new(), jobs: 1, times: 1, out: None, table: None };
    while let Some(word) = words.next() {
        let value = words.next().unwrap_or_else(|| panic!("{word} needs a value"));
        let number = |of: &str| value.parse::<usize>().unwrap_or_else(|error| panic!("a number of {of}: {error}")).max(1);
        match word.as_str() {
            "--clips" => found.clips = value.split(',').map(str::to_string).collect(),
            "--jobs" => found.jobs = number("jobs"),
            "--times" => found.times = number("times"),
            "--out" => found.out = Some(PathBuf::from(value)),
            "--table" => found.table = Some(PathBuf::from(value)),
            _ => panic!("no option {word}"),
        }
    }
    found
}

/// The clips there is a saved plan of. An archive with a dot in its name, as `NAME.noise.npz`, holds a
/// part of one.
fn names(options: &Options) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&options.plans)
        .expect("a readable folder")
        .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().strip_suffix(".npz")?.to_string()))
        .filter(|name| !name.contains('.') && !KEPT_BACK.iter().any(|start| name.starts_with(start)))
        .filter(|name| options.clips.is_empty() || options.clips.contains(name))
        .collect();
    names.sort();
    names
}

fn main() {
    let options = options();
    let names = names(&options);
    let laws = Laws::measured();
    let clips = match options.what.as_str() {
        "files" => return files(&options, &names),
        "clips" => side_by_side(options.jobs, &names, |name| planned_here(laws, &options, name)),
        "plans" => {
            let there: Vec<String> = names.into_iter().filter(|name| options.beside.join(format!("{name}.npz")).exists()).collect();
            side_by_side(options.jobs, &there, |name| {
                let plan = |folder: &Path| plans::plan(laws, &saved(folder, name));
                let beside = Beside::of(laws, &plan(&options.beside), &plan(&options.plans));
                Compared { name: name.to_string(), beside, ..Compared::default() }
            })
        }
        other => panic!("no such comparison: {other}"),
    };
    report(&clips);
    if let Some(file) = &options.table {
        let table = Value::List(clips.iter().map(Compared::figures).collect());
        std::fs::write(file, table.dumps()).expect("a file to write the table to");
    }
}

/// `work` on every clip, `jobs` at a time, in the clips' order.
fn side_by_side(jobs: usize, names: &[String], work: impl Fn(&str) -> Compared + Sync) -> Vec<Compared> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let clip = work(name);
                    done.lock().expect("no other job failed").push(clip);
                }
            });
        }
    });
    let mut done = done.into_inner().expect("no job failed");
    done.sort_by(|a, b| a.name.cmp(&b.name));
    done
}

/// A saved plan without its clip.
fn saved(folder: &Path, name: &str) -> Reference {
    let bytes = std::fs::read(folder.join(format!("{name}.npz"))).unwrap_or_else(|error| panic!("{name}: {error}"));
    let stages = Npz::parse(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
    Reference { name: name.to_string(), samples: Vec::new(), sr: 48000, stages, dir: folder.to_path_buf() }
}

fn files(options: &Options, names: &[String]) {
    let laws = Laws::measured();
    let (mut values, mut unlike, mut in_laws, mut same_lines, mut lines, mut read) = (0, 0, 0, 0, 0, 0);
    let (mut widest, mut power, mut gain, mut mixer) = (0.0f64, 0.0f64, 0.0f64, 0);
    for name in names {
        let reference = saved(&options.plans, name);
        let plan = plans::plan(laws, &reference);
        let ours = plan::predicted_power(&plan.classes, &plan.voiced, &reference.table("target"));
        let apart = |(ours, theirs): (&f64, &f64)| (ours - theirs).abs() / theirs.max(1e-30);
        power = ours.iter().zip(&plan.power).map(apart).fold(power, f64::max);
        gain = gain.max((plan::common_gain(laws, &plan.classes, &plan.voiced, &plan.power) - plan.gain_db).abs());
        let volumes = plan::mixer(laws, &plan.classes, &plan.voiced, &plan.noise, plan.gain_db);
        mixer += volumes.iter().zip(&plan.mixer).map(|(ours, theirs)| support::differing(ours, theirs)).sum::<usize>();

        let (says, made_by) = plans::words(name);
        let file = phrase::phrase(laws, &plan, &says, made_by).unwrap_or_else(|why| panic!("{name}: {why:?}"));
        let got = phrase::text(&file).unwrap_or_else(|| panic!("{name}: a value that is no number"));
        let want = std::fs::read_to_string(options.beside.join(format!("{name}.phrase.json")))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        lines += want.lines().count();
        same_lines += want.lines().zip(got.lines()).filter(|(want, got)| want == got).count();
        let (want, got_value) = (json::parse(&want).expect("JSON"), json::parse(&got).expect("JSON"));
        values += count(&want);
        for gap in plans::apart(&want, &got_value) {
            if gap.at.starts_with("/laws/") && gap.share < 1e-9 {
                in_laws += 1;
                widest = widest.max(gap.share);
            } else {
                unlike += 1;
                eprintln!("{name}: {gap:?}");
            }
        }
        match Phrase::from_json("From a saved plan", &got) {
            Ok(phrase) => {
                read += 1;
                let frames = got_value["frames"]["class"].as_list().map_or(0, <[json::Value]>::len);
                assert_eq!((phrase.frames(), i64::from(phrase.home_key())), (frames, got_value["key"].as_i64().unwrap_or(0)), "{name}");
            }
            Err(why) => eprintln!("{name}: the app refuses it: {why}"),
        }
    }
    eprintln!(
        "{} plans. From Python's own fits: power within {power:.1e} of itself, the common gain within {gain:.1e} dB, {mixer} mixer \
         values differ.\n{values} values in the phrase files: {unlike} differ outside the laws, {in_laws} in the laws by {widest:.1e} \
         of themselves at most. {same_lines} of {lines} lines are the same byte for byte. The app reads {read}.",
        names.len()
    );
}

fn count(value: &json::Value) -> usize {
    match value {
        json::Value::List(items) => items.iter().map(count).sum(),
        json::Value::Table(entries) => entries.iter().map(|(_, value)| count(value)).sum(),
        _ => 1,
    }
}

/// One clip's plan beside Python's plan of it.
#[derive(Default)]
struct Compared {
    name: String,
    /// How long each `phrase_of` took, from the samples to the text, s.
    whole: Vec<f64>,
    /// How long the quickest of them took by stage, and the longest it went without asking, s.
    by_stage: [f64; 4],
    longest_wait: f64,
    beside: Beside,
    refused: Option<String>,
}

/// One entry of a table for a file.
fn entry(name: &str, value: Value) -> (String, Value) {
    (name.to_string(), value)
}

fn whole_numbers(values: [usize; 2]) -> Value {
    Value::List(values.map(|value| Value::Int(value as i64)).to_vec())
}

fn numbers(values: &[f64]) -> Value {
    Value::List(values.iter().copied().map(Value::Float).collect())
}

impl Compared {
    /// Everything there is to say of the clip, for a file.
    fn figures(&self) -> Value {
        let beside = &self.beside;
        let within = |tally: &Tally| whole_numbers([tally.within, tally.frames]);
        let others = [
            ("class", beside.classes),
            ("the voice's key", beside.keys),
            ("the breath's key", beside.breath_keys),
            ("RIGHT's noise", beside.kinds),
            ("through or past RIGHT's bands", beside.shapes),
            ("a noise in one plan only", beside.noise_on),
        ];
        Value::Table(vec![
            entry("name", Value::Text(self.name.clone())),
            entry("refused", self.refused.clone().map_or(Value::Null, Value::Text)),
            entry("frames", Value::Int(beside.frames as i64)),
            entry("whole_s", numbers(&self.whole)),
            entry("by_stage_s", numbers(&self.by_stage)),
            entry("longest_step_s", Value::Float(self.longest_wait)),
            entry("other", Value::Table(others.map(|(name, count)| entry(name, Value::Int(count as i64))).to_vec())),
            entry("within", Value::Table(CONTROLS.iter().zip(&beside.tallies).map(|(name, tally)| entry(name, within(tally))).collect())),
            entry("left_as_numbered", Value::List(beside.as_numbered.iter().map(within).collect())),
            entry("every_knob", within(&beside.every_knob)),
            entry("every_level", within(&beside.every_level[0])),
            entry("every_level_no_gain", within(&beside.every_level[1])),
            entry("voice_cost", numbers(&beside.voice_cost)),
            entry("noise_cost", numbers(&beside.noise_cost)),
            entry("gain_db", Value::Float(beside.gain_db)),
            entry("voice_apart_db", Value::Float(beside.voice_gap.rms())),
            entry("noise_apart_db", Value::Float(beside.noise_gap.rms())),
            entry("places", Value::List(beside.places.iter().map(place).collect())),
        ])
    }
}

fn place(place: &Place) -> Value {
    let what = |off: &beside::Off| Value::List(vec![Value::Text(off.what.to_string()), Value::Int(off.frames as i64), Value::Float(off.most)]);
    Value::Table(vec![
        entry("frames", whole_numbers([place.from, place.to])),
        entry("past_a_bar", Value::Int(place.frames as i64)),
        entry("what", Value::List(place.what.iter().map(what).collect())),
        entry("voice_apart_db", Value::Float(place.voice_gap.rms())),
        entry("noise_apart_db", Value::Float(place.noise_gap.rms())),
    ])
}

/// What the files made here carry beside the sound.
const MADE_BY: &str = "crates/ps3300-plan/examples/plan_parity.rs, from a recording";

fn planned_here(laws: &Laws, options: &Options, name: &str) -> Compared {
    let wav = options.beside.join(format!("{name}.wav"));
    let reference = Reference::load(&options.plans, name, &wav).unwrap_or_else(|why| panic!("{why}"));
    let mut found = Compared { name: name.to_string(), ..Compared::default() };
    let says = format!("the clip {name}");
    let (clip, words) = (Clip { samples: &reference.samples, sample_rate: reference.sr }, Words { says: &says, made_by: MADE_BY });
    let mut text = None;
    for _ in 0..options.times {
        let (began, mut last, mut stage) = (Instant::now(), Instant::now(), Stage::Listening);
        let (mut by_stage, mut longest_wait) = ([0.0; 4], 0.0f64);
        let made = phrase_of(clip, words, &mut |progress| {
            let waited = last.elapsed().as_secs_f64();
            by_stage[stage as usize] += waited;
            longest_wait = longest_wait.max(waited);
            (last, stage) = (Instant::now(), progress.stage);
            true
        });
        by_stage[stage as usize] += last.elapsed().as_secs_f64();
        let whole = began.elapsed().as_secs_f64();
        let made = match made {
            Ok(made) => made,
            Err(why) => return Compared { refused: Some(why.to_string()), ..found },
        };
        assert!(*text.get_or_insert_with(|| made.clone()) == made, "{name}: planned twice, and the two are not the same");
        if found.whole.iter().all(|before| whole < *before) {
            (found.by_stage, found.longest_wait) = (by_stage, longest_wait);
        }
        found.whole.push(whole);
    }
    let text = text.expect("planned at least once");
    Phrase::from_json("Planned here", &text).unwrap_or_else(|why| panic!("{name}: the app refuses it: {why}"));
    if let Some(folder) = &options.out {
        std::fs::write(folder.join(format!("{name}.phrase.json")), &text).expect("a folder to write in");
    }
    // The same plan once more, for the parts of it that the file leaves out.
    let ours = plan::plan_clip(laws, &reference.samples, reference.sr, &mut |_| true).expect("it was planned before");
    let file = phrase::phrase(laws, &ours, &says, MADE_BY).expect("it was written before");
    assert!(phrase::text(&file).as_ref() == Some(&text), "{name}: planned once more, and the two are not the same");
    found.beside = Beside::of(laws, &ours, &plans::plan(laws, &reference));
    found
}

fn report(clips: &[Compared]) {
    let mut totals = [Tally::default(); CONTROLS.len()];
    let (mut voice, mut noise, mut voice_gap, mut noise_gap) = ([0.0; 2], [0.0; 2], Gap::default(), Gap::default());
    for clip in clips {
        if let Some(why) = &clip.refused {
            eprintln!("{:<18} not planned: {why}", clip.name);
            continue;
        }
        let (beside, under) = (&clip.beside, clip.beside.under(0.95));
        if clip.whole.is_empty() {
            eprint!("{:<18} | ", clip.name);
        } else {
            let [quickest, slowest] = [f64::min, f64::max].map(|pick| clip.whole.iter().copied().reduce(pick).unwrap_or(f64::NAN));
            eprint!(
                "{:<18} {quickest:>5.2} to {slowest:>5.2} s (listening {:.2}, voice {:.2}, noise {:.2}; longest step {:.2}) | ",
                clip.name, clip.by_stage[0], clip.by_stage[1], clip.by_stage[2], clip.longest_wait
            );
        }
        eprintln!(
            "{:>3} frames, other class {}, key {}, breath key {}, noise {}, shape {}, on {} | cost of voice {:+.2}%, of noise {:+.2}% | \
             sounds apart: voice {:.2}, noise {:.2} dB | gain {:+.2} dB | under 95%: {}",
            beside.frames,
            beside.classes,
            beside.keys,
            beside.breath_keys,
            beside.kinds,
            beside.shapes,
            beside.noise_on,
            over(beside.voice_cost),
            over(beside.noise_cost),
            beside.voice_gap.rms(),
            beside.noise_gap.rms(),
            beside.gain_db,
            if under.is_empty() { "none".to_string() } else { under.join(", ") },
        );
        for (total, tally) in totals.iter_mut().zip(&beside.tallies) {
            total.merge(tally);
        }
        for side in 0..2 {
            voice[side] += beside.voice_cost[side];
            noise[side] += beside.noise_cost[side];
        }
        voice_gap.merge(&beside.voice_gap);
        noise_gap.merge(&beside.noise_gap);
    }
    let planned: Vec<&Beside> = clips.iter().filter(|clip| clip.refused.is_none()).map(|clip| &clip.beside).collect();
    let sum = |of: fn(&Beside) -> usize| planned.iter().map(|beside| of(beside)).sum::<usize>();
    let clips_where = |is: fn(&Beside) -> bool| planned.iter().filter(|beside| is(beside)).count();
    eprintln!(
        "\n{} of {} clips, {} frames, {:.0} s of planning. Frames with another class {}, key {}, breath key {}, noise {}, shape {}, \
         on {}.\nTotal cost against Python's: voice {:+.2}%, noise {:+.2}%. Over 1% more in {} clips for the voice, {} for the noise.\n\
         The sounds lie apart by {:.2} dB rms in the voice's harmonics, {:.2} dB in the noise's bands. The common gain moves by over 0.5 \
         dB in {} clips.",
        planned.len(),
        clips.len(),
        sum(|beside| beside.frames),
        clips.iter().flat_map(|clip| &clip.whole).sum::<f64>(),
        sum(|beside| beside.classes),
        sum(|beside| beside.keys),
        sum(|beside| beside.breath_keys),
        sum(|beside| beside.kinds),
        sum(|beside| beside.shapes),
        sum(|beside| beside.noise_on),
        over(voice),
        over(noise),
        clips_where(|beside| over(beside.voice_cost) > 1.0),
        clips_where(|beside| over(beside.noise_cost) > 1.0),
        voice_gap.rms(),
        noise_gap.rms(),
        clips_where(|beside| beside.gain_db.abs() > 0.5),
    );
    for (total, name) in totals.iter().zip(CONTROLS) {
        eprintln!("{name:<20} within its bar in {:>5.1}% of {} frames", 100.0 * total.share(), total.frames);
    }
    let whole = |of: fn(&Beside) -> Tally| {
        let mut total = Tally::default();
        planned.iter().for_each(|beside| total.merge(&of(beside)));
        100.0 * total.share()
    };
    eprintln!(
        "LEFT's RESONATOR 1, 2 and 3 as they are numbered: {:.1}%, {:.1}% and {:.1}%.",
        whole(|beside| beside.as_numbered[0]),
        whole(|beside| beside.as_numbered[1]),
        whole(|beside| beside.as_numbered[2]),
    );
    eprintln!(
        "Of the frames that sound, {:.1}% have every knob within its bar, {:.1}% every level as played, {:.1}% every level before the \
         common gain.\nThe plans differ by a bar in {} places. In {} of them the sounds are predicted to lie over 1 dB rms apart.",
        whole(|beside| beside.every_knob),
        whole(|beside| beside.every_level[0]),
        whole(|beside| beside.every_level[1]),
        sum(|beside| beside.places.len()),
        sum(|beside| beside.places.iter().filter(|place| place.voice_gap.rms() > 1.0 || place.noise_gap.rms() > 1.0).count()),
    );
}
