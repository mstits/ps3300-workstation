//! False Witness. Two generated thirds share a level allowance under the
//! player's fifth. Only the window's explicit choice enables the gesture.
use super::*;

pub const PUSH: push::Push = push::Push {
    mode: "false_witness",
    word: "major",
    moves: "Hold a fifth on LEFT. Slide from the minor third on CENTER to the major third on RIGHT. Release to return to minor.",
};

const END: u8 = 64;

impl Policy {
    /// No setup patch, microphone, pitch correction or keyboard mirror.
    /// The compiled volume outputs declare the ownership and message budget.
    /// Merely naming a custom policy false_witness never grants it notes.
    pub fn false_witness() -> Result<Self, String> {
        let mut policy = Self::new(PolicySpec {
            name: PUSH.mode.into(),
            description: Some(PUSH.moves.into()),
            voice_gate_dbfs: None,
            setup: None,
            rules: [("minor", 2), ("major", 3)].into_iter().map(|(id, panel)| PolicyRule {
                id: id.into(),
                input: PolicyInput::KeysHeld,
                smoothing_ms: Some(0.0),
                map: PolicyMap::Linear { from: [0.0, 2.0], to: [0.0, 0.0], unit: None },
                target: PolicyTarget { field: "ch_volume".into(), panels: Some(vec![panel]) },
                hysteresis_steps: Some(1.0),
                max_rate_hz: Some(100.0),
                range: None, band_hz: None, when: None, duck: None, motion: None, strike: None,
            }).collect(),
            mirror_keys: None, switches: Vec::new(), held_notes: None, sung_notes: None,
            panel_detune_cents: None, vocoder: false, vocoder_voice: None, sloppy: None,
            character: None, key_voice: None, phrase: None, gesture: None,
        })?;
        policy.witness = true;
        Ok(policy)
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Witness {
    armed: bool,
    pub(super) root: Option<u8>,
    pub(super) levels: [u8; 2],
    pub(super) limits: Option<[u8; 2]>,
    fade: f32,
}

impl Witness {
    pub(super) fn step(&mut self, inputs: &PolicyInputs, live: &HardwarePatch) {
        let limits = self.limits.take().unwrap_or([127; 2]);
        // Never add a voice under a hand that was already down on entry or
        // bring a muted part back under a held chord when a switch returns.
        let open = mixer::CH_ON.iter().all(|&cc| live.get(CcTarget::Mixer, cc) >= 64)
            && limits.iter().all(|&cap| crate::run_mixer::level_under(END, cap) > 4);
        self.armed = open && (inputs.keys.is_empty() || self.armed);
        self.root = match inputs.keys.as_slice() {
            [a, b] if self.armed && on_keyboard(a) && on_keyboard(b) && a.abs_diff(*b) == 7 => Some(*a.min(b)),
            _ => None,
        };
        let target = if inputs.push.is_finite() { inputs.push.clamp(0.0, 1.0) } else { 0.0 };
        // Slew by at most one twelfth per policy tick. No delayed events
        // survive key release or the end of the policy.
        self.fade += (target - self.fade).clamp(-1.0 / 12.0, 1.0 / 12.0);
        self.levels = if self.root.is_some() {
            [share(limits[0], 1.0 - self.fade), share(limits[1], self.fade)]
        } else { [0; 2] };
    }
}

/// Invert the existing mixer law *after* the player's limit and MIDI rounding.
/// For the two thirds the fractions sum to one. This bounds the modeled sum
/// of amplitudes. The underlying level table was measured on LEFT alone.
fn share(limit: u8, portion: f32) -> u8 {
    let at = |ask| crate::run_mixer::level_under(ask, limit);
    let end = at(END);
    if end <= 4 || portion <= 0.0 { return 0; }
    if portion >= 1.0 { return END; }
    let db = curves::volume_db(end) + 20.0 * f64::from(portion).log10();
    let (mut lo, mut hi) = (0, END);
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if curves::volume_db(at(mid)) <= db { lo = mid; } else { hi = mid; }
    }
    if at(lo) <= 4 { 0 } else { lo }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_mixer::{level_under, RunSees};

    fn play(r: &mut Runner, keys: &[u8], push: f32, limits: [u8; 2], enabled: bool) -> Vec<(u8, u8, bool)> {
        let mut h = HardwarePatch::default();
        for cc in mixer::CH_ON { h.set(CcTarget::Mixer, cc, 127); }
        if !enabled { h.set(CcTarget::Mixer, mixer::CH_ON[2], 0); }
        let sees = RunSees { sounds: h.clone(), asked: h, limits: [127, limits[0], limits[1]], set: [127, limits[0], limits[1]], loaded: 0 };
        let mut notes = vec![];
        for _ in 0..25 {
            let x = PolicyInputs { keys: keys.to_vec(), push, ..Default::default() };
            let writes = r.tick_in_run(r.ticks() as f64 / TICK_HZ, &x, &sees);
            assert!(writes.len() <= 2 && writes.iter().all(|w| w.target == CcTarget::Mixer && mixer::CH_VOLUME[1..].contains(&w.cc)));
            notes.extend(r.take_notes().into_iter().map(|n| (n.panel, n.note, n.velocity > 0)));
        }
        notes
    }

    #[test]
    fn witness_owns_only_thirds_of_a_bare_fifth_and_yields_to_the_player() {
        let p = Policy::false_witness().unwrap();
        let mut r = Runner::new(p);
        let mut keys = |k: &[u8]| play(&mut r, k, 0., [127; 2], true);
        assert!(keys(&[60, 67]).is_empty(), "a fifth held at entry is not a fresh chord");
        assert!(keys(&[]).is_empty());
        assert!(keys(&[60, 66]).is_empty());
        assert_eq!(keys(&[60, 67]), [(1, 63, true), (2, 64, true)]);
        assert_eq!(keys(&[60, 64, 67]), [(1, 63, false), (2, 64, false)]);
        assert!(keys(&[60, 63, 67]).is_empty());
        assert_eq!(keys(&[96, 89]), [(1, 92, true), (2, 93, true)]);
        assert_eq!(keys(&[48, 55]), [(1, 92, false), (2, 93, false), (1, 51, true), (2, 52, true)]);
        assert_eq!(keys(&[]), [(1, 51, false), (2, 52, false)]);
        assert!(r.sounding().is_empty());
    }

    #[test]
    fn witness_uses_existing_claims_and_cannot_be_enabled_by_a_name() {
        let p = Policy::false_witness().unwrap();
        assert!(p.plays_notes() && p.keys_suffice() && !p.needs_voice());
        assert_eq!(p.push(), Some(&PUSH));
        assert_eq!(p.most_ccs_per_tick(), 2);
        assert!(!p.may_write(CcTarget::Mixer, mixer::CH_VOLUME[0]));
        assert!(mixer::CH_VOLUME[1..].iter().all(|&cc| p.may_write(CcTarget::Mixer, cc)));
        let copy = Policy::new(p.spec().clone()).unwrap();
        assert!(!copy.plays_notes() && copy.push().is_none());
    }

    #[test]
    fn witness_fade_follows_limits_without_restriking_and_mute_requires_release() {
        let mut r = Runner::new(Policy::false_witness().unwrap());
        let run = |r: &mut Runner, k: &[u8], pct: f32, cap, on| play(r, k, pct, cap, on);
        run(&mut r, &[], 0., [127; 2], true);
        let fifth = &[53, 60];
        assert_eq!(run(&mut r, fifth, 0., [127; 2], true).len(), 2);
        assert_eq!(r.witness.levels, [64, 0]);
        assert!(run(&mut r, fifth, 0.5, [127; 2], true).is_empty());
        assert_eq!(r.witness.levels, [48; 2]);
        assert!(run(&mut r, fifth, 0.5, [72; 2], true).is_empty());
        assert_eq!(r.witness.levels.map(|a| level_under(a, 72)), [42; 2]);
        assert!(run(&mut r, fifth, 1., [72; 2], true).is_empty());
        assert_eq!(r.witness.levels, [0, 64]);
        assert_eq!(run(&mut r, fifth, 1., [72; 2], false), [(1, 56, false), (2, 57, false)]);
        assert_eq!(r.witness.levels, [0; 2]);
        assert!(run(&mut r, fifth, 1., [72; 2], true).is_empty());
        run(&mut r, &[], 0., [72; 2], true);
        assert_eq!(run(&mut r, fifth, 0., [72; 2], true).len(), 2);
        assert_eq!(run(&mut r, fifth, 0., [0, 72], true).len(), 2);
    }

    /// A short tick on the way back to minor admitted CC 62 before
    /// the other side could drop below 26. Check the actual requests
    /// retained between ticks, including CCs suppressed by the rate limit.
    #[test]
    fn witness_thirds_share_one_rate_limit_under_uneven_ticks() {
        let mut r = Runner::new(Policy::false_witness().unwrap());
        let mut h = HardwarePatch::default();
        for cc in mixer::CH_ON { h.set(CcTarget::Mixer, cc, 127); }
        let mut sees = RunSees { sounds: h.clone(), asked: h, limits: [127; 3], set: [127; 3], loaded: 0 };
        let gain = |cc| if cc <= 4 { 0.0 } else { 10f64.powf(curves::volume_db(cc) / 20.) };
        for i in 0..300 {
            let time_s = f64::from(10 * i + i % 2) / 1000.;
            let push = match i {
                15..=143 => (i - 15) as f32 / 128.,
                144..=271 => (271 - i) as f32 / 128.,
                _ => 0.,
            };
            let keys = if i < 10 { vec![] } else { vec![60, 67] };
            let inputs = PolicyInputs { time_s, push, keys, ..Default::default() };
            for w in r.tick_in_run(time_s, &inputs, &sees) {
                sees.asked.set(w.target, w.cc, w.value);
                sees.sounds.set(w.target, w.cc, w.value);
            }
            let [a, b] = [1, 2].map(|p| sees.sounds.get(CcTarget::Mixer, mixer::CH_VOLUME[p]));
            assert!(gain(a) + gain(b) <= gain(END) + 1e-10, "{i}: {a}, {b}");
            if i == 143 { assert!(b >= 62); }
            if i == 299 { assert_eq!([a, b], [64, 0]); }
        }
    }

    #[test]
    fn witness_bounds_the_sum_after_the_player_limits_on_both_sides() {
        let gain = |cc| if cc <= 4 { 0.0 } else { 10f64.powf(curves::volume_db(cc) / 20.) };
        for cap in 0..=127 {
            let end = gain(level_under(END, cap));
            let mut last = 0;
            for pos in 0..=128 {
                let t = pos as f32 / 128.;
                let ask = share(cap, t);
                let level = level_under(ask, cap);
                let target = end * f64::from(t);
                assert!(ask <= END && level <= cap && level >= last);
                assert!(gain(level) <= target + 1e-10, "{cap} at {pos}");
                if ask < END && level_under(ask + 1, cap) > 4 {
                    assert!(gain(level_under(ask + 1, cap)) > target - 1e-10 || ask == 0);
                }
                last = level;
            }
        }
    }
}
