//! Silent Stage Chirp comparison. Run `cargo run -p ps3300-core --example character_chords`.
//! Each run holds C6, adds A5 then F5, lifts F5 then A5, and releases C6.
//! A separate branch presses a new top key. All measurements are runner decisions.
use ps3300_core::{
    cc::{mixer, panel},
    hardware::HardwarePatch,
    policy::{CharacterEnergy, MATCH_KEYS_FIRST_MS, Policy, PolicyInputs, Runner, STAGE_SENSITIVITY_DB, TICK_HZ, stage_mode},
    semantic::SemanticPatch,
    settings::Singing,
    strike::Sloppy,
};

const SEEDS: u32 = 64;
const STAGES: [(usize, &[u8]); 5] = [(200, &[84]), (100, &[81, 84]), (200, &[77, 81, 84]), (100, &[81, 84]), (200, &[84])];

// The eight LEFT controls the character owns. The separate keyboard switch
// changes EM RELEASE, which is outside the character's restoration scope.
fn left(p: &HardwarePatch) -> [u8; 8] {
    use panel::*;
    [SG_MOD_ON, MG1_WAVEFORM, MG1_FREQ, SG_SCALE, SG_WAVEFORM, SG_COARSE, DLPF_CUTOFF, SG_MOD_MG1]
        .map(|cc| p.panels[0][cc as usize])
}

#[derive(Default)]
struct Counts {
    starts: u32,
    between: Vec<usize>,
    closed: u32,
    energy_sum: f32,
    // Compare the first tick after a lower press with the same tick without it.
    changed: u32,
    gate: u32,
    scale: u32,
    coarse: u32,
}

fn tick(r: &mut Runner, live: &mut HardwarePatch, at: usize, keys: &[u8]) {
    let time_s = at as f64 / TICK_HZ;
    let inputs = PolicyInputs { keys: keys.to_vec(), time_s, ..Default::default() };
    let mut expected = Vec::new();
    for &(_, key) in r.sounding() {
        if !keys.contains(&key) {
            expected.push((1, key, false));
        }
    }
    for &key in keys {
        if !r.sounding().contains(&(1, key)) {
            expected.push((1, key, true));
        }
    }
    let writes = r.tick(time_s, &inputs, live);
    assert!(writes.len() <= r.policy().most_ccs_per_tick());
    for w in writes {
        live.set(w.target, w.cc, w.value);
    }
    let sent: Vec<_> = r.take_notes().iter().map(|n| (n.panel, n.note, n.velocity > 0)).collect();
    assert_eq!(sent, expected, "CENTER mirror at tick {at}");
    assert_eq!(keys.len(), r.sounding().len());
    assert!(keys.iter().all(|&key| r.sounding().contains(&(1, key))));
}

fn compare(name: &str, gesture: &str, chord_size: Option<bool>) {
    let mut counts: [Counts; 5] = Default::default();
    let mut phrases = 0;
    let mut more = 0;
    let mut tied = 0;
    for seed in 1..=SEEDS {
        let settings = Singing { character: name.into(), ..Default::default() };
        let mut spec = stage_mode("chirp", STAGE_SENSITIVITY_DB, settings).unwrap();
        spec.sloppy = Some(Sloppy { on: false, amount_pct: 0, seed });
        if let Some(hold) = chord_size {
            let c = spec.character.as_mut().unwrap();
            c.energy_input = Some(CharacterEnergy::CHORD_SIZE);
            c.hold_phrase = hold;
        }
        let mut live = HardwarePatch::default();
        let mut sound = SemanticPatch::from_hardware(&live);
        sound.apply(spec.setup.as_ref().unwrap());
        sound.write_into(&mut live);
        let before = live.clone();
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let mut at = 0;
        let mut prior = (0, 0);
        let mut starts = [0; 5];
        for (i, (ticks, keys)) in STAGES.into_iter().enumerate() {
            let s = &mut counts[i];
            if i == 1 {
                let mut raised = r.clone();
                let mut higher = live.clone();
                tick(&mut raised, &mut higher, at, &[84, 86]);
                let state = raised.live_character().unwrap();
                assert_eq!((state.key, state.phrases, state.syllables), (Some(86), 2, Some(1)));
                tick(&mut raised, &mut higher, at + 1, &[84]);
                tick(&mut raised, &mut higher, at + 2, &[]);
            }
            let mut last = None;
            for j in 0..ticks {
                if j == 0 && (i == 1 || i == 2) {
                    let mut held = live.clone();
                    let mut same = r.clone();
                    tick(&mut same, &mut held, at, STAGES[i - 1].1);
                    tick(&mut r, &mut live, at, keys);
                    let level = |p: &HardwarePatch| p.mixer[mixer::CH1_VOLUME as usize];
                    let changed = |cc: u8| u32::from(live.panels[0][cc as usize] != held.panels[0][cc as usize]);
                    if left(&live) != left(&held) || level(&live) != level(&held) {
                        s.changed += 1;
                        if chord_size == Some(true) {
                            // Energy can select a different next syllable on a natural boundary.
                            let a = same.live_character().unwrap();
                            let b = r.live_character().unwrap();
                            eprintln!("{name} seed {seed} tick {at} · without / with lower key · phrase {} / {} · syllable {} / {} · LEFT volume {} / {}",
                                a.phrases, b.phrases, a.syllables.unwrap(), b.syllables.unwrap(), level(&held), level(&live));
                        }
                    }
                    s.gate += u32::from((level(&held) > 0) != (level(&live) > 0));
                    s.scale += changed(panel::SG_SCALE);
                    s.coarse += changed(panel::SG_COARSE);
                } else {
                    tick(&mut r, &mut live, at, keys);
                }
                let state = r.live_character().unwrap();
                assert_eq!((state.key, state.held_keys), (Some(84), keys.len()));
                let current = (state.phrases, state.syllables.unwrap());
                if current != prior {
                    starts[i] += 1;
                    if let Some(prev) = last {
                        s.between.push(at - prev);
                    }
                    last = Some(at);
                }
                prior = current;
                s.closed += u32::from(live.mixer[mixer::CH1_VOLUME as usize] == 0);
                if j + 1 == ticks {
                    s.energy_sum += state.energy.unwrap();
                }
                at += 1;
            }
            s.starts += starts[i];
        }
        assert_eq!(prior.0, if chord_size == Some(true) { 1 } else { 3 }, "{name} {gesture} seed {seed}");
        more += u32::from(starts[2] > starts[0]);
        tied += u32::from(starts[2] == starts[0]);
        phrases += prior.0;
        for t in at..=at + (MATCH_KEYS_FIRST_MS / 10.) as usize + 1 {
            tick(&mut r, &mut live, t, &[]);
            assert!(!r.live_character().unwrap().playing);
            assert_eq!(live.mixer[mixer::CH1_VOLUME as usize], 0);
            assert_eq!(left(&live), left(&before));
        }
        assert_eq!(live, before, "after the separate keyboard switch releases");
    }
    eprintln!("{name} {gesture} · {phrases} phrase starts across {SEEDS} seeds");
    eprintln!("  Three keys vs opening C6, starts over two seconds · {more} more, {tied} equal, {} fewer", SEEDS - more - tied);
    for (i, (s, (n, keys))) in counts.iter_mut().zip(STAGES).enumerate() {
        s.between.sort_unstable();
        // Upper median of intervals with both syllable starts inside this stage.
        let ms = s.between[s.between.len() / 2] * 10;
        let closed = 100. * s.closed as f32 / (n as f32 * SEEDS as f32);
        let energy = 100. * s.energy_sum / SEEDS as f32;
        eprintln!("  {keys:?} · {} starts · {ms} ms apart · {closed:.1}% LEFT closed · final energy {energy:.1}%", s.starts);
        if i == 1 || i == 2 {
            eprintln!("    lower press changed LEFT {} · gate {} · scale {} · coarse {}", s.changed, s.gate, s.scale, s.coarse);
        }
    }
}

fn main() {
    for name in ["Bright", "Low"] {
        for (gesture, hold) in [("Speed", None), ("Chord size (restart)", Some(false)), ("Chord size", Some(true))] {
            compare(name, gesture, hold);
        }
    }
}
