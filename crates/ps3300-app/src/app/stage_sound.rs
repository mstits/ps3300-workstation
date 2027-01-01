//! What the synth's audio input hears, as a page can draw it, and whether keys are held on open
//! panels while it hears nothing: the synth's volume down, a cable out, the wrong input chosen.
//!
//! A look copies the newest samples from the input's ring, half a second of them at most, and waits
//! for nothing, so it may stand in a frame. Nothing is read between looks and nothing runs after one.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ps3300_audio::HubInput;
use ps3300_audio::hub::peak_dbfs;
use ps3300_core::cc::{mixer, panel};
use ps3300_core::codec::cc_to_unit;
use ps3300_core::curves;
use ps3300_core::hardware::{CcTarget, HardwarePatch};

/// The least and the most of the input one look reads. A page at rest looks ten times a second, and
/// each look reads all that came since the one before, so a short note between two is not missed.
const WINDOW: (Duration, Duration) = (Duration::from_millis(100), Duration::from_millis(500));
/// How fast the level drawn falls, dB a second. It rises at once.
const FALL_DB_S: f32 = 24.0;
/// Over this the synth is heard, the loudest 50 ms, RMS dBFS. The input's noise with nothing playing
/// read -71 on the microAUDIO (reference/measured-response.md, Tuning calibration), and a single
/// panel -22 to -25. It is where a run takes the synth for sounding too (`policy_tools`).
const HEARD_DBFS: f32 = -65.0;
/// How long keys are held, over the time their panels' ATTACK takes to rise, before nothing heard is
/// said.
const PATIENCE: Duration = Duration::from_millis(1500);
/// Under held keys the panels may be shut this long and count as open still: a mode shuts and opens them
/// with every syllable, and what is said of the synth would come and go with it.
const SYLLABLES: Duration = Duration::from_secs(1);
/// A panel whose VOLUME is further down than this may be under [`HEARD_DBFS`] with nothing wrong.
const OPEN_DB: f64 = -30.0;

/// What plays the synth: the keys held on each panel, a bit a key, and the panels as they are set.
pub(super) struct Playing {
    keys: [u128; 3],
    /// The panels that are switched on with their volume up.
    open: [bool; 3],
    /// The longest rise among them.
    rise: Duration,
}

impl Playing {
    pub fn of(keys: [u128; 3], live: &HardwarePatch) -> Self {
        let open = std::array::from_fn(|p| {
            let set = |cc| f64::from(cc_to_unit(live.get(CcTarget::Mixer, cc)));
            set(mixer::CH_ON[p]) >= 0.5 && curves::CH_VOLUME.forward(set(mixer::CH_VOLUME[p])).value > OPEN_DB
        });
        let rise = (0..3u8).filter(|p| open[usize::from(*p)] && keys[usize::from(*p)] != 0).map(|p| {
            let knob = f64::from(cc_to_unit(live.get(CcTarget::Panel(p), panel::EM_ATTACK)));
            curves::EM_ATTACK.forward(knob).value.max(0.0)
        });
        Self { keys, open, rise: Duration::from_secs_f64(rise.fold(0.0, f64::max) / 1000.0) }
    }

    /// The keys held on open panels.
    fn sounding(&self) -> [u128; 3] {
        std::array::from_fn(|p| if self.open[p] { self.keys[p] } else { 0 })
    }
}

/// What a page draws.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Heard {
    /// The peak level of the synth's audio input, dBFS: up at once, down at [`FALL_DB_S`]. `None`
    /// while no input is open and delivering.
    pub level_dbfs: Option<f32>,
    /// Keys are held on open panels and the input has heard nothing since they went down, for longer
    /// than they take to rise. Never said of an input that is closed. A note that was heard and died
    /// away under a held key, as a plucked sound does, is not that.
    pub nothing: bool,
}

/// The input between looks.
#[derive(Default)]
pub(super) struct SynthSound {
    of: Weak<HubInput>,
    /// The level drawn, and when.
    shown: Option<(f32, Instant)>,
    /// Since when nothing has been heard of the last key struck. `None` once it has been, or with no
    /// key held.
    unheard: Option<Instant>,
    /// The log has it that nothing is heard.
    said: bool,
    /// The keys on open panels at the look before.
    keys: [u128; 3],
    /// Since when no key has been on an open panel.
    shut: Option<Instant>,
}

impl SynthSound {
    pub fn look(&mut self, input: Option<&Arc<HubInput>>, playing: &Playing, now: Instant) -> Heard {
        let Some(input) = input.filter(|i| i.is_live()) else {
            *self = Self::default();
            return Heard::default();
        };
        if !Weak::ptr_eq(&self.of, &Arc::downgrade(input)) {
            *self = Self { of: Arc::downgrade(input), ..Self::default() };
        }
        let ago = self.shown.map(|(_, at)| now.saturating_duration_since(at));
        let window = ago.unwrap_or(WINDOW.0).clamp(WINDOW.0, WINDOW.1);
        let newest = input.last_seconds(window.as_secs_f32());
        // Overwritten as it was copied: no reading, so what stood stands.
        if newest.is_empty() {
            return Heard { level_dbfs: self.shown.map(|(db, _)| db), nothing: false };
        }
        let fallen = self.shown.map_or(f32::NEG_INFINITY, |(db, at)| db - FALL_DB_S * now.saturating_duration_since(at).as_secs_f32());
        let level = peak_dbfs(&newest).max(fallen);
        self.shown = Some((level, now));

        let block = (input.sample_rate as usize / 20).max(1);
        let loudest = newest.chunks(block).map(|c| c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).fold(0.0, f32::max);
        // A page that was out of sight cannot say what was heard meanwhile.
        let missed = ago.is_some_and(|a| a > WINDOW.1);
        let heard = missed || 10.0 * loudest.max(1e-12).log10() > HEARD_DBFS;

        let keys = playing.sounding();
        let struck = (0..3).any(|p| keys[p] & !self.keys[p] != 0);
        self.keys = keys;
        self.shut = (keys == [0; 3]).then(|| self.shut.unwrap_or(now));
        let shut_long = self.shut.is_some_and(|at| playing.keys == [0; 3] || now.saturating_duration_since(at) > SYLLABLES);
        if heard || shut_long {
            self.unheard = None;
        } else if struck {
            // Another key in a silence is no new start: the words would never come under a phrase.
            self.unheard.get_or_insert(now);
        }
        let nothing = self.unheard.is_some_and(|since| now.saturating_duration_since(since) > PATIENCE + playing.rise);
        if nothing && !self.said {
            tracing::warn!("keys are held on open panels and nothing is heard on {}, which reads {level:.0} dBFS", input.device);
        }
        self.said = nothing;
        Heard { level_dbfs: Some(level), nothing }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::safety_tests::LogLines;
    use ps3300_audio::hub::Writer;

    const SR: u32 = 8000;
    const KEY: u128 = 1 << 60;

    /// An input, looked at every 50 ms of a clock of the test's own. What is fed is stamped ahead, so
    /// that a busy machine does not make the input read as stalled.
    struct Rig {
        input: Arc<HubInput>,
        w: Writer,
        sound: SynthSound,
        at: Instant,
        live: HardwarePatch,
    }

    impl Rig {
        fn new() -> Self {
            let (input, w) = HubInput::synthetic("Test Synth", 0, SR);
            let mut live = HardwarePatch::default();
            for p in 0..3 {
                live.set(CcTarget::Mixer, mixer::CH_ON[p], 127);
                live.set(CcTarget::Mixer, mixer::CH_VOLUME[p], 90);
                live.set(CcTarget::Panel(p as u8), panel::EM_ATTACK, 0);
            }
            Self { input, w, sound: SynthSound::default(), at: Instant::now(), live }
        }

        fn feed(&mut self, db: f32, ms: u32) {
            let a = 10f32.powf(db / 20.0);
            let x: Vec<f32> = (0..SR * ms / 1000).map(|i| a * (i as f32 * 0.7).sin()).collect();
            self.w.push_block(x.into_iter(), None, Instant::now() + Duration::from_secs(60));
        }

        fn look(&mut self, keys: [u128; 3]) -> Heard {
            self.sound.look(Some(&self.input), &Playing::of(keys, &self.live), self.at)
        }

        /// `keys` held for `ms` over a tone at `db`: the looks at it, every 50 ms.
        fn plays(&mut self, keys: [u128; 3], db: f32, ms: u32) -> Vec<Heard> {
            (0..ms / 50)
                .map(|_| {
                    self.feed(db, 50);
                    self.at += Duration::from_millis(50);
                    self.look(keys)
                })
                .collect()
        }
    }

    fn said(looks: &[Heard]) -> usize {
        looks.iter().filter(|h| h.nothing).count()
    }

    /// The level goes up at once and down at its own rate, whatever the time between looks, and there
    /// is none with the input closed or gone. Seen failing with the fall left out: -80 at once; and
    /// with the closed input's level kept.
    #[test]
    fn the_level_is_steady_and_none_when_the_input_is_closed() {
        let mut r = Rig::new();
        assert_eq!(r.look([0; 3]).level_dbfs, None, "nothing came yet");
        let level = |h: Option<&Heard>| h.unwrap().level_dbfs.unwrap();
        assert!((level(r.plays([0; 3], -20.0, 200).last()) + 20.0).abs() < 0.5);
        // The window still has the tone in it at the first look: the fall is measured after that.
        r.plays([0; 3], -80.0, 200);
        let from = level(r.plays([0; 3], -80.0, 50).last());
        let after = level(r.plays([0; 3], -80.0, 500).last());
        assert!((from - after - 12.0).abs() < 0.1, "{from} to {after} in half a second");
        assert!((level(r.plays([0; 3], -10.0, 50).last()) + 10.0).abs() < 0.5, "up at once");
        r.input.close();
        assert_eq!(r.look([KEY, 0, 0]), Heard::default());
        assert_eq!(r.sound.look(None, &Playing::of([KEY, 0, 0], &r.live), r.at), Heard::default());
        assert!(r.sound.shown.is_none(), "an input opened later starts anew");
    }

    /// Keys held on open panels with nothing heard are said after the wait, once, and no sooner for a
    /// panel that rises slowly. No key, a shut panel, a panel turned down, one switched off, a sound,
    /// a sound that died under the key, and a page that did not look are none of it. Seen failing with
    /// the panels not looked at, the rise left out, and a heard note forgotten.
    #[test]
    fn nothing_heard_is_said_of_keys_held_on_open_panels_alone() {
        let quiet = -80.0;
        let mut r = Rig::new();
        r.plays([0; 3], quiet, 300);
        assert_eq!(said(&r.plays([0; 3], quiet, 5000)), 0, "no key");
        let (log, _guard) = LogLines::capture_from(tracing::Level::WARN);
        let looks = r.plays([KEY, 0, 0], quiet, 3000);
        let lines = log.lines();
        assert_eq!(lines.iter().filter(|l| l.contains("nothing is heard on Test Synth")).count(), 1, "logged once: {lines:?}");
        let first = looks.iter().position(|h| h.nothing).expect("it is said");
        assert!((1450..=1650).contains(&(first * 50)), "after {} ms", first * 50);
        assert_eq!(said(&looks), looks.len() - first, "and stands");
        assert_eq!(said(&r.plays([KEY, KEY << 3, 0], quiet, 500)), 10, "another key is no new start");
        assert_eq!(said(&r.plays([KEY, 0, 0], -30.0, 200)), 0, "it is heard");
        assert_eq!(said(&r.plays([KEY, 0, 0], quiet, 5000)), 0, "it died away under the key");
        r.plays([0; 3], quiet, 100);
        assert!(said(&r.plays([KEY, 0, 0], quiet, 3000)) > 0, "the same key again is a new note");

        // A slow attack: 0.8 rises in 1.26 s.
        r.plays([0; 3], quiet, 100);
        r.live.set(CcTarget::Panel(0), panel::EM_ATTACK, 102);
        let first = r.plays([KEY, 0, 0], quiet, 4000).iter().position(|h| h.nothing).expect("it is said");
        assert!((2650..=2950).contains(&(first * 50)), "after {} ms", first * 50);

        for (cc, v) in [(mixer::CH_VOLUME[0], 0), (mixer::CH_VOLUME[0], 6), (mixer::CH_ON[0], 0)] {
            r.plays([0; 3], quiet, 100);
            let was = r.live.get(CcTarget::Mixer, cc);
            r.live.set(CcTarget::Mixer, cc, v);
            assert_eq!(said(&r.plays([KEY, 0, 0], quiet, 5000)), 0, "CC {cc} at {v}");
            r.live.set(CcTarget::Mixer, cc, was);
        }

        // Out of sight for a while: what was heard then is not known.
        r.plays([0; 3], quiet, 100);
        r.plays([KEY, 0, 0], quiet, 200);
        r.at += Duration::from_secs(9);
        assert_eq!(said(&r.plays([KEY, 0, 0], quiet, 5000)), 0);
    }

    /// A voice that opens and shuts the panels over a held key does not take the words away and bring
    /// them back; panels shut for good do. Seen failing with `SYLLABLES` at 0: they came and went.
    #[test]
    fn the_words_stand_through_syllables() {
        let (quiet, mut r) = (-80.0, Rig::new());
        r.plays([KEY, 0, 0], quiet, 2000);
        let mut looks = Vec::new();
        for _ in 0..8 {
            r.live.set(CcTarget::Mixer, mixer::CH_VOLUME[0], 0);
            looks.extend(r.plays([KEY, 0, 0], quiet, 100));
            r.live.set(CcTarget::Mixer, mixer::CH_VOLUME[0], 90);
            looks.extend(r.plays([KEY, 0, 0], quiet, 400));
        }
        assert_eq!(said(&looks), looks.len());
        r.live.set(CcTarget::Mixer, mixer::CH_VOLUME[0], 0);
        assert!(!r.plays([KEY, 0, 0], quiet, 1200).last().unwrap().nothing);
    }

    /// A short note between two looks of a page at rest is heard. Seen failing with every look reading
    /// its shortest window: the words came under a note that had sounded.
    #[test]
    fn a_short_note_between_two_looks_is_heard() {
        let mut r = Rig::new();
        r.plays([0; 3], -80.0, 300);
        r.plays([KEY, 0, 0], -80.0, 100);
        r.feed(-30.0, 60);
        r.feed(-80.0, 340);
        r.at += Duration::from_millis(400);
        r.look([KEY, 0, 0]);
        assert_eq!(said(&r.plays([KEY, 0, 0], -80.0, 4000)), 0);
    }
}
