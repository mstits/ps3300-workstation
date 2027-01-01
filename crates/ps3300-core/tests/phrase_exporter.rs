//! The app takes what `scripts/measure/planned_speech` writes.
//!
//! The fixture is the phrase file it makes of the synthetic clip in
//! `scripts/measure/test_planned_speech.py`, and a test there checks that it still makes the same one.

use ps3300_core::phrase::Phrase;

#[test]
fn the_app_takes_what_the_exporter_writes() {
    let phrase = Phrase::from_json("Burst and vowel", include_str!("fixtures/phrase-synthetic.phrase.json")).unwrap();
    assert_eq!((phrase.frames(), phrase.home_key(), phrase.says()), (51, 59, "a burst and a vowel"));
}
