//! A run moves what sounds, and a held pulse trims one FINE of it. Neither is the player's own. So a page
//! of the Sound Lab has to make the same of the sound while one of them goes on as with nothing over it.
//! Each test here walks one way through the pages with nothing, with a run and with a pulse, and compares.

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_core::cc::mixer;
use ps3300_midi::EngineConfig;

use super::*;
use crate::app::stage::tests::window::Dir;
use crate::snapshot_tests::{copy_idea_invitation, send_idea_reply};

const SETTLE: usize = 4;
const M: CcTarget = CcTarget::Mixer;
const LEFT: CcTarget = CcTarget::Panel(0);
const CENTER: CcTarget = CcTarget::Panel(1);

/// What goes on over the player's sound.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Over {
    Nothing,
    Run,
    Pulse,
}

/// The window with no instrument, on a sound with a high peak on LEFT and that volume turned to full by
/// hand. The speaker saver holds it lower, and a run keeps it as it was set.
struct Bench {
    h: Harness<'static, Ps3300App>,
    engine: Arc<Engine>,
    over: Over,
    /// The FINE of LEFT as the player has it, which a pulse trims.
    fine: u8,
    /// What the run or the pulse wrote last.
    wrote: u8,
    dir: Dir,
}

impl Bench {
    fn new(way: &str, over: Over) -> Self {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let fine = engine.write(|s| {
            s.set_ccs_live(&[(M, mixer::CH1_ON, 127), (LEFT, pn::DLPF_PEAK, 110), (LEFT, pn::RESO_INT, 110), (M, mixer::CH1_VOLUME, 127)]);
            s.set_by_hand(M, mixer::CH1_VOLUME);
            assert_eq!(s.live_patch.get(M, mixer::CH1_VOLUME), ps3300_core::safety::CAP_SINGLE);
            let fine = s.live_patch.get(LEFT, pn::SG_FINE);
            match over {
                Over::Nothing => {}
                Over::Run => s.begin_run(),
                Over::Pulse => s.trimmed_fine = Some((0, fine)),
            }
            fine
        });
        let dir = Dir::new(&format!("lab-{way}-{over:?}"));
        let (e, library, [w, h]) = (engine.clone(), PresetLibrary::new(dir.0.clone()), DEFAULT_WINDOW);
        let h = Harness::builder().with_size((w, h)).build_eframe(move |cc| Ps3300App::new(None, cc, e, library, 3300, true));
        let mut bench = Self { h, engine, over, fine, wrote: 40, dir };
        bench.h.state_mut().lab.open = true;
        bench.goes_on();
        bench
    }

    /// The run or the pulse writes again, and not what it wrote before.
    fn goes_on(&mut self) {
        self.wrote += 1;
        let v = self.wrote;
        self.engine.write(|s| match self.over {
            Over::Nothing => {}
            Over::Run => {
                s.set_run_ccs(&[(M, mixer::CH1_VOLUME, 0), (LEFT, pn::DLPF_CUTOFF, v), (LEFT, pn::DLPF_PEAK, v), (CENTER, pn::RESO_1, v)]);
            }
            Over::Pulse => {
                s.set_cc_live(LEFT, pn::SG_FINE, v);
            }
        });
        self.h.run_steps(SETTLE);
    }

    fn press(&mut self, label: &str) {
        self.goes_on();
        let node = self.h.query_by_label(label).filter(|n| !n.accesskit_node().is_disabled());
        node.unwrap_or_else(|| panic!("{label} is not there to press, {:?}", self.over)).click();
        self.h.run_steps(SETTLE);
    }

    /// Press Apply, which is one undo step when it goes through.
    fn apply(&mut self) {
        let steps = |b: &Self| b.engine.read(|s| s.history.len().0);
        let before = steps(self);
        self.press("Apply offline");
        assert_eq!(steps(self), before + 1, "Apply was refused, {:?}", self.over);
    }

    /// Until the preset that was asked for is in the library.
    fn is_saved(&mut self) {
        let until = Instant::now() + Duration::from_secs(20);
        while self.h.state().lab.saving.is_some() {
            assert!(Instant::now() < until, "the preset is not saved, {:?}", self.over);
            self.h.run_steps(2);
            std::thread::yield_now();
        }
    }

    /// The run or the pulse ends and gives back what it moved.
    fn ends(&mut self) {
        self.engine.write(|s| match self.over {
            Over::Nothing => {}
            Over::Run => {
                s.end_run().expect("the run went on to here");
            }
            Over::Pulse => {
                // A FINE that somebody else set would have ended it (`beat_tools::RunFine::theirs`).
                assert_eq!(s.live_patch.get(LEFT, pn::SG_FINE), self.wrote, "the pulse has its FINE to the end");
                s.set_cc_live(LEFT, pn::SG_FINE, self.fine);
                s.trimmed_fine = None;
            }
        });
    }

    /// Every sound the player has: what sounds, the XY corners and the presets.
    fn sounds(&self) -> Vec<(String, HardwarePatch)> {
        let (live, corners) = self.engine.read(|s| (s.live_patch.clone(), s.corner_patches.clone()));
        let mut all = vec![("the sound".to_owned(), live)];
        for (name, patch) in ["A", "B", "C", "D"].iter().zip(corners) {
            all.extend(patch.map(|p| (format!("corner {name}"), p)));
        }
        let library = PresetLibrary::new(self.dir.0.clone());
        all.extend(library.list().iter().map(|p| (p.name.clone(), library.load(&p.name).unwrap().to_hardware())));
        all
    }
}

/// `way` through the pages leaves the player the same sounds whatever goes on over theirs. `makes` is how
/// many: the one that plays, and each corner and preset it makes.
fn makes_the_same(tag: &str, makes: usize, way: impl Fn(&mut Bench)) {
    let left = |over| {
        let mut bench = Bench::new(tag, over);
        way(&mut bench);
        bench.ends();
        bench.sounds()
    };
    let alone = left(Over::Nothing);
    assert_eq!(alone.len(), makes, "{:?}", alone.iter().map(|s| &s.0).collect::<Vec<_>>());
    for over in [Over::Run, Over::Pulse] {
        let sounds = left(over);
        assert_eq!(sounds.iter().map(|s| &s.0).collect::<Vec<_>>(), alone.iter().map(|s| &s.0).collect::<Vec<_>>(), "{over:?}");
        for ((name, now), (_, was)) in sounds.iter().zip(&alone) {
            let off: Vec<_> = now.diff(was).map(|(target, cc, v)| (target, cc, v, was.get(target, cc))).collect();
            assert_eq!(off, [], "{name}, {over:?}");
        }
    }
}

#[test]
fn a_dial_is_staged_and_applied_on_the_players_own_sound() {
    makes_the_same("dial", 2, |b| {
        b.h.state_mut().lab.cutoff = -0.2;
        b.press("A");
        b.apply();
    });
}

#[test]
fn pins_are_laid_out_on_the_players_own_sound() {
    makes_the_same("pins", 3, |b| {
        for label in ["Sound idea", "Pin idea", "Pins to XY", "Stage selected corners"] {
            b.press(label);
        }
    });
}

#[test]
fn a_reply_is_asked_for_and_applied_on_the_players_own_sound() {
    makes_the_same("reply", 2, |b| {
        b.h.state_mut().test_idea_inbox();
        b.press("Sound idea");
        let brief = copy_idea_invitation(&mut b.h);
        b.goes_on();
        send_idea_reply(&mut b.h, &brief, true);
        b.press("Review on panels");
        b.press("B");
        b.apply();
    });
}

#[test]
fn a_dial_is_taught_on_the_players_own_sound() {
    makes_the_same("teach", 2, |b| {
        b.h.state_mut().open_goal(Goal::Teach);
        for label in ["Mark A", "Sketch B", "Save movement"] {
            b.press(label);
        }
        b.is_saved();
    });
}
