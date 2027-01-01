//! The crate's one call as the app makes it: a clip in, the text of a phrase file out, a progress line
//! on the way, and a sentence for the player when there is nothing to make.

mod support;

use ps3300_core::phrase::Phrase;
use ps3300_plan::analysis::Class;
use ps3300_plan::{Clip, Error, Progress, SAMPLE_RATE, Stage, Words, analysis, is_clipped, json, phrase_of};
use support::Reference;

const WORDS: Words = Words { says: "a hiss, then \"a vowel\"", made_by: "tests/phrase_of.rs" };

/// A test clip of a hiss, a vowel and a hiss.
fn spoken() -> Vec<f64> {
    Reference::fixture("synthetic").samples
}

/// What comes of a clip when the answer is yes `yes` times and then no, and what was asked.
fn asked(samples: &[f64], yes: usize) -> (Result<String, Error>, Vec<Progress>) {
    let mut asked = Vec::new();
    let made = phrase_of(Clip { samples, sample_rate: SAMPLE_RATE }, WORDS, &mut |progress| {
        asked.push(progress);
        asked.len() <= yes
    });
    (made, asked)
}

#[test]
fn a_clip_becomes_a_phrase_the_app_plays() {
    let (made, _) = asked(&spoken(), usize::MAX);
    let text = made.expect("a phrase");
    let phrase = Phrase::from_json("From a clip", &text).expect("a file the app takes");
    assert_eq!((phrase.says(), phrase.file().made_by.as_str()), (WORDS.says, WORDS.made_by));
    // Its frames and its key are those of Python's file of the same clip.
    let theirs = std::fs::read_to_string(support::fixtures().join("synthetic.phrase.json")).expect("a fixture");
    let (ours, theirs) = (json::parse(&text).unwrap(), json::parse(&theirs).unwrap());
    assert_eq!((&ours["key"], &ours["frames"]["class"]), (&theirs["key"], &theirs["frames"]["class"]));
    assert_eq!(ours["noises"], theirs["noises"]);
}

#[test]
fn the_progress_line_runs_from_nothing_to_all_and_never_back() {
    // Two clips on end have two voices to fit.
    let samples = [spoken(), Reference::fixture("hiss").samples].concat();
    let (made, asked) = asked(&samples, usize::MAX);
    assert!(made.is_ok(), "{made:?}");
    assert_eq!(asked[0], Progress { stage: Stage::Listening, done: 0.0 });
    assert_eq!(asked[asked.len() - 1], Progress { stage: Stage::Writing, done: 1.0 });
    for pair in asked.windows(2) {
        assert!(pair[0].stage <= pair[1].stage && pair[0].done <= pair[1].done, "{pair:?}");
    }
    // Listening moves it on, and so does each of the four starts of the two voices.
    let at = |stage: Stage| asked.iter().filter(|at| at.stage == stage).map(|at| at.done).collect::<Vec<f32>>();
    let voices = at(Stage::Voice);
    assert!(voices[0] > 0.0 && voices.windows(2).all(|pair| pair[0] < pair[1]), "{voices:?}");
    assert_eq!(voices.len(), 8);
}

/// All the noise of a clip is most of its plan, so the line moves on inside it and a cancel is heard there.
#[test]
fn a_long_noise_moves_the_line_and_hears_a_no_all_along() {
    // A second of hiss after the words, which is one stretch of a hundred frames.
    let samples = [spoken(), at_level(&room(48_000, false), -20.0)].concat();
    let (made, all) = asked(&samples, usize::MAX);
    assert!(made.is_ok(), "{made:?}");
    let noise: Vec<f32> = all.iter().filter(|at| at.stage == Stage::Noise).map(|at| at.done).collect();
    let longest = noise.windows(2).map(|pair| pair[1] - pair[0]).fold(0.0, f32::max);
    assert!(noise[noise.len() - 1] - noise[0] > 0.8, "{} to {}", noise[0], noise[noise.len() - 1]);
    assert!(longest < 0.15, "the line stands still over {longest} of the plan");
    // Between two of its moves it is asked again and again.
    let most_alike = noise.chunk_by(|a, b| a == b).map(<[f32]>::len).max().unwrap_or(0);
    assert!(noise.len() > 300 && most_alike > 10, "{} questions, {most_alike} on one place", noise.len());
}

#[test]
fn a_no_ends_it_wherever_it_comes() {
    let samples = spoken();
    let (_, all) = asked(&samples, usize::MAX);
    // The first question of each stage, the last one, and every ninetieth between.
    let begins = |yes: &usize| *yes == 0 || all[*yes].stage != all[yes - 1].stage || *yes + 1 == all.len();
    for yes in (0..all.len()).filter(|yes| yes % 90 == 0 || begins(yes)) {
        let (made, asked) = asked(&samples, yes);
        assert_eq!((made, asked.len()), (Err(Error::Stopped), yes + 1), "after {yes} times yes");
    }
}

/// What a microphone hears of an empty room: a low rumble, or a hiss.
fn room(count: usize, rumble: bool) -> Vec<f64> {
    let (mut state, mut low) = (1u32, 0.0);
    (0..count)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let hiss = f64::from(state) / f64::from(u32::MAX) - 0.5;
            // One pole at 100 Hz.
            low = 0.987 * low + hiss;
            if rumble { low } else { hiss }
        })
        .collect()
}

/// A key speaks when it is pressed, and not after the second the room was recorded for.
#[test]
fn the_room_before_and_after_the_words_is_left_out() {
    let words = at_level(&spoken(), -20.0);
    let heard = |samples: &[f64]| {
        let text = asked(samples, usize::MAX).0.expect("a phrase");
        let classes = json::parse(&text).unwrap()["frames"]["class"].as_numbers().unwrap();
        let of = |class: Class| classes.iter().filter(|&&had| had == f64::from(class as u8)).count() as i64;
        [classes.len() as i64, of(Class::Unvoiced), of(Class::Voiced)]
    };
    let clean = heard(&words);
    for rumble in [false, true] {
        for under in [32.0, 38.0] {
            // The words begin after a second, and a second follows them.
            let mut samples = at_level(&room(words.len() + 96_000, rumble), -20.0 - under);
            for (sample, word) in samples[48_000..].iter_mut().zip(&words) {
                *sample += word;
            }
            let heard = heard(&samples);
            eprintln!("a room {under} dB under, rumble {rumble}: frames, noise, voice {heard:?}, without it {clean:?}");
            assert!(heard.iter().zip(clean).all(|(heard, clean)| (heard - clean).abs() <= 6), "{heard:?} for {clean:?}");
        }
    }
}

/// Whether a clip is taken up at all: it is refused, or the first question comes.
fn refused(samples: &[f64]) -> Option<Error> {
    match asked(samples, 0) {
        (Err(Error::Stopped), asked) if asked.len() == 1 => None,
        (Err(why), asked) if asked.is_empty() => Some(why),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_clip_of_another_length_or_rate_is_refused_before_any_work() {
    let samples = spoken();
    assert_eq!(refused(&samples), None);
    let other_rate = phrase_of(Clip { samples: &samples, sample_rate: 44_100 }, WORDS, &mut |_| panic!("it was taken up"));
    assert_eq!(other_rate, Err(Error::WrongRate(44_100)));
    // A tenth of a second to 30 s.
    let lasting = |count: usize| samples.iter().copied().cycle().take(count).collect::<Vec<f64>>();
    let voice = &samples[20_000..];
    assert_eq!(refused(&voice[..4_800]), None);
    assert_eq!(refused(&voice[..4_799]), Some(Error::TooShort));
    assert_eq!(refused(&[]), Some(Error::TooShort));
    assert_eq!(refused(&lasting(1_440_000)), None);
    assert_eq!(refused(&lasting(1_440_001)), Some(Error::TooLong));
}

#[test]
fn a_clip_with_a_sample_that_is_no_number_is_refused() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut samples = spoken();
        samples[12_345] = bad;
        assert_eq!(refused(&samples), Some(Error::Damaged), "{bad}");
    }
}

/// The clip with its loudest 20 ms at `level_db`.
fn at_level(samples: &[f64], level_db: f64) -> Vec<f64> {
    let loudest = analysis::level_db(samples, SAMPLE_RATE).into_iter().fold(f64::NEG_INFINITY, f64::max);
    samples.iter().map(|sample| sample * 10f64.powf((level_db - loudest) / 20.0)).collect()
}

/// The clip as 16-bit samples hold it: rounded, and cut off at full scale.
fn in_16_bits(samples: &[f64]) -> Vec<f64> {
    samples.iter().map(|sample| (sample * 32768.0).round().clamp(-32768.0, 32767.0) / 32768.0).collect()
}

#[test]
fn a_clip_too_quiet_to_read_is_refused() {
    let samples = spoken();
    assert_eq!(refused(&at_level(&samples, -59.9)), None);
    assert_eq!(refused(&at_level(&samples, -60.1)), Some(Error::TooQuiet));
    assert_eq!(refused(&vec![0.0; 48_000]), Some(Error::TooQuiet));
}

#[test]
fn a_clip_with_its_peaks_cut_off_is_refused() {
    let samples = spoken();
    let peak = samples.iter().fold(0.0f64, |peak, sample| peak.max(sample.abs()));
    // The clip `over` dB louder than fits into 16 bits.
    let cut = |over: f64| in_16_bits(&samples.iter().map(|sample| sample / peak * 10f64.powf(over / 20.0)).collect::<Vec<f64>>());
    assert_eq!(refused(&cut(-0.1)), None);
    assert_eq!(refused(&cut(0.5)), None);
    assert_eq!(refused(&cut(12.0)), Some(Error::Clipped));
    // It stays distorted when it is turned down.
    assert_eq!(refused(&cut(12.0).iter().map(|sample| 0.2 * sample).collect::<Vec<f64>>()), Some(Error::Clipped));
    // A quiet recording has flat tops too: a peak lasts for a few samples of one step.
    assert_eq!(refused(&in_16_bits(&at_level(&samples, -55.0))), None);
}

/// The app asks this of a recording before it brings it to the planner's rate.
#[test]
fn peaks_cut_off_are_found_at_the_rate_they_were_recorded_at() {
    for sample_rate in [22_050, 44_100, 48_000, 96_000, 192_000] {
        let clipped = |peak: f64| {
            let tone = (0..sample_rate).map(|n| peak * (std::f64::consts::TAU * 1000.0 * n as f64 / sample_rate as f64).sin());
            is_clipped(&Clip { samples: &in_16_bits(&tone.collect::<Vec<f64>>()), sample_rate })
        };
        assert!(clipped(2.0), "a tone 6 dB over full scale at {sample_rate}");
        // At 192 kHz each peak of the quiet one lasts for seven samples of one step.
        assert!(!clipped(0.99) && !clipped(80.0 / 32768.0), "a whole tone at {sample_rate}");
    }
}

/// An empty recording is one flat top from end to end. "Record it again at a lower level" is no help there.
#[test]
fn a_recording_of_nothing_is_not_distorted() {
    let clipped = |samples: &[f64]| is_clipped(&Clip { samples, sample_rate: SAMPLE_RATE });
    let step = 1.0 / 32768.0;
    assert!(!clipped(&[0.0; 48_000]));
    // A converter that stands one step off nothing, and one that flickers between two.
    assert!(!clipped(&[step; 48_000]) && !clipped(&[-step; 48_000]));
    assert!(!clipped(&(0..48_000).map(|n| step * f64::from(n / 100 % 2)).collect::<Vec<f64>>()));
    let hum = |peak: f64| in_16_bits(&(0..48_000).map(|n| peak * (std::f64::consts::TAU * 50.0 * f64::from(n) / 48_000.0).sin()).collect::<Vec<f64>>());
    assert!(!clipped(&hum(2.0 * step)));
    // What is loud enough to plan is still told from a clipped one.
    let cut: Vec<f64> = hum(0.02).iter().map(|sample| sample.clamp(-0.01, 0.01)).collect();
    assert!(clipped(&cut));
}

#[test]
fn a_clip_without_a_voice_is_refused_before_any_fit() {
    // Half a second of noise that never repeats.
    let mut state = 1u32;
    let noise: Vec<f64> = (0..24_002)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0.1 * (f64::from(state) / f64::from(u32::MAX) - 0.5)
        })
        .collect();
    // The same with its low end taken off and a quiet hum put there: the tracker follows the hum, and
    // the hiss rule makes noise of every frame it follows.
    let hum = |n: usize| 0.01 * (std::f64::consts::TAU * 120.0 * n as f64 / 48_000.0).sin();
    let buried: Vec<f64> = noise.windows(3).enumerate().map(|(n, x)| x[2] - 2.0 * x[1] + x[0] + hum(n)).collect();
    for (clip, listened) in [(noise, 1), (buried, 2)] {
        let (made, asked) = asked(&clip, usize::MAX);
        assert_eq!(made, Err(Error::NoVoice));
        // What the tracker heard decides how far it listens. It never comes to a fit.
        assert_eq!(asked.iter().map(|at| at.stage).collect::<Vec<Stage>>(), vec![Stage::Listening; listened]);
    }
}

#[test]
fn a_refusal_is_one_sentence_that_says_what_to_do() {
    for why in [
        Error::WrongRate(44_100),
        Error::TooShort,
        Error::TooLong,
        Error::Damaged,
        Error::TooQuiet,
        Error::Clipped,
        Error::NoVoice,
        Error::NoResult,
    ] {
        let said = why.to_string();
        let (trouble, remedy) = said.split_once(": ").unwrap_or_else(|| panic!("{said}"));
        assert!(trouble.starts_with(char::is_uppercase) && !remedy.is_empty(), "{said}");
        assert!(said.ends_with('.') && said.matches('.').count() == 1, "{said}");
    }
}
