//! The parts of a sound a player can name, "the attack", "the filter", and the controls each one
//! is. Every control of the synth that MIDI reaches belongs to one part and to no other, so a part
//! kept from one sound onto another moves what its name says and nothing else.
//!
//! Nothing here sends anything. A part of a sound comes out as a sparse patch ([`part_of`]), which
//! goes through the same edit as any other change, and [`moves`] lists control by control what lies
//! between two sounds.

use serde::Serialize;
use serde_json::{Value, json};

use crate::cc::{PANEL_NAMES, PITCH_CLASS_NAMES, mixer};
use crate::codec::{Codec, Mg1Waveform, OctaveFootage, ParamValue, SelectorEnum, SgWaveform, cc_to_bipolar, cc_to_switch, cc_to_unit};
use crate::hardware::{CcTarget, HardwarePatch};
use crate::semantic::{FieldInfo, MIXER_FIELDS, MixerParams, PANEL_FIELDS, PanelParams, PartialMixerParams, PartialPanelParams, PartialSemanticPatch, SemanticPatch};

/// A part of a sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// How fast the sound comes in: EM ATTACK.
    Attack,
    /// What the level does after that: EM DECAY, SUSTAIN and RELEASE.
    Envelope,
    /// CUTOFF, PEAK, KBD FILTER BALANCE and EXPAND.
    Filter,
    /// The three resonators and their intensity.
    Resonance,
    /// The waveform and PWM INTENSITY.
    Tone,
    /// SCALE, COARSE, FINE and the 12 temperament pots.
    Tuning,
    /// MG1, MG2, every modulation depth and switch, sample and hold, and the general envelope.
    Modulation,
    /// Each panel's mixer switch and volume, and its balance across the keys.
    Mix,
}

impl Part {
    pub const ALL: [Part; 8] = [Part::Attack, Part::Envelope, Part::Filter, Part::Resonance, Part::Tone, Part::Tuning, Part::Modulation, Part::Mix];

    /// The part as a player says it.
    pub fn word(self) -> &'static str {
        match self {
            Part::Attack => "attack",
            Part::Envelope => "envelope",
            Part::Filter => "filter",
            Part::Resonance => "resonance",
            Part::Tone => "tone",
            Part::Tuning => "tuning",
            Part::Modulation => "modulation",
            Part::Mix => "mix",
        }
    }

    /// What it does to the sound, for someone who has never touched a synthesizer.
    pub fn hint(self) -> &'static str {
        match self {
            Part::Attack => "How fast the sound comes in when a key goes down",
            Part::Envelope => "How it fades while a key is held and after it is let go",
            Part::Filter => "How bright or dark it is",
            Part::Resonance => "The three peaks that give it a vowel or a body",
            Part::Tone => "The raw waveform before anything shapes it",
            Part::Tuning => "Its octave and how the panels are tuned against each other",
            Part::Modulation => "Everything that moves by itself: vibrato, wobble, drift",
            Part::Mix => "How loud each panel is",
        }
    }

    /// This part's controls on one panel, as `p` has them.
    fn on_panel(self, p: &PanelParams) -> PartialPanelParams {
        let rest = PartialPanelParams::default();
        match self {
            Part::Attack => PartialPanelParams { em_attack: Some(p.em_attack), ..rest },
            Part::Envelope => PartialPanelParams { em_decay: Some(p.em_decay), em_sustain: Some(p.em_sustain), em_release: Some(p.em_release), ..rest },
            Part::Filter => PartialPanelParams {
                cutoff: Some(p.cutoff),
                peak: Some(p.peak),
                kbd_filter_balance: Some(p.kbd_filter_balance),
                expand: Some(p.expand),
                ..rest
            },
            Part::Resonance => PartialPanelParams {
                reso_intensity: Some(p.reso_intensity),
                reso_1: Some(p.reso_1),
                reso_2: Some(p.reso_2),
                reso_3: Some(p.reso_3),
                ..rest
            },
            Part::Tone => PartialPanelParams { sg_waveform: Some(p.sg_waveform), sg_pwm_intensity: Some(p.sg_pwm_intensity), ..rest },
            Part::Tuning => PartialPanelParams {
                scale: Some(p.scale),
                coarse_semitones: Some(p.coarse_semitones),
                fine_cents: Some(p.fine_cents),
                temperament_cents: Some(p.temperament_cents),
                ..rest
            },
            Part::Modulation => PartialPanelParams {
                sg_mod_reverse: Some(p.sg_mod_reverse),
                sg_mod_on: Some(p.sg_mod_on),
                sg_mod_mg1: Some(p.sg_mod_mg1),
                sg_mod_ext: Some(p.sg_mod_ext),
                cutoff_mod_on: Some(p.cutoff_mod_on),
                cutoff_mod_mg1: Some(p.cutoff_mod_mg1),
                cutoff_mod_ext: Some(p.cutoff_mod_ext),
                reso_mg2_mod_on: Some(p.reso_mg2_mod_on),
                amp_mod: Some(p.amp_mod),
                amp_mod_on: Some(p.amp_mod_on),
                mg1_waveform: Some(p.mg1_waveform),
                mg1_freq: Some(p.mg1_freq),
                mg2_freq: Some(p.mg2_freq),
                ..rest
            },
            Part::Mix => PartialPanelParams { kbd_volume_balance: Some(p.kbd_volume_balance), ..rest },
        }
    }

    /// The part the control `cc` of `target` belongs to, or `None` for a CC that is no control.
    pub fn of(target: CcTarget, cc: u8) -> Option<Part> {
        let field = field_of(target, cc)?;
        match target {
            CcTarget::Mixer => Some(if channel_of(cc).is_some() { Part::Mix } else { Part::Modulation }),
            CcTarget::Panel(_) => {
                let any = PanelParams::default();
                Self::ALL.into_iter().find(|part| part.on_panel(&any).field_mask() & (1 << field.cc[0]) != 0)
            }
        }
    }
}

/// The table row of the control `cc` of `target`.
fn field_of(target: CcTarget, cc: u8) -> Option<&'static FieldInfo> {
    let fields = if target == CcTarget::Mixer { MIXER_FIELDS } else { PANEL_FIELDS };
    fields.iter().find(|f| f.cc.contains(&cc))
}

/// The panel whose mixer switch or volume `cc` is.
fn channel_of(cc: u8) -> Option<usize> {
    mixer::CH_ON.iter().chain(&mixer::CH_VOLUME).position(|&c| c == cc).map(|i| i % 3)
}

/// Panel `i`'s switch and volume, as `m` has them.
fn channel(i: usize, m: &MixerParams) -> PartialMixerParams {
    let rest = PartialMixerParams::default();
    match i {
        0 => PartialMixerParams { ch1_on: Some(m.ch1_on), ch1_volume: Some(m.ch1_volume), ..rest },
        1 => PartialMixerParams { ch2_on: Some(m.ch2_on), ch2_volume: Some(m.ch2_volume), ..rest },
        _ => PartialMixerParams { ch3_on: Some(m.ch3_on), ch3_volume: Some(m.ch3_volume), ..rest },
    }
}

/// The sample and hold and the general envelope, which every panel shares.
fn shared(m: &MixerParams) -> PartialMixerParams {
    PartialMixerParams {
        sh_synchro: Some(m.sh_synchro),
        sh_clock: Some(m.sh_clock),
        geg_trigger_auto: Some(m.geg_trigger_auto),
        geg_delay: Some(m.geg_delay),
        geg_attack: Some(m.geg_attack),
        geg_release: Some(m.geg_release),
        ..Default::default()
    }
}

/// Whether `m` sets something every panel shares.
pub fn names_shared(m: &PartialMixerParams) -> bool {
    m.sh_synchro.is_some() || m.sh_clock.is_some() || m.geg_trigger_auto.is_some() || m.geg_delay.is_some() || m.geg_attack.is_some() || m.geg_release.is_some()
}

/// `parts` of the sound `from`, on `panels` (LEFT, CENTER, RIGHT) alone, as a sparse patch. The
/// sample and hold and the general envelope come with the modulation of all three panels only: they
/// reach every panel, so moving them for one would change the others.
pub fn part_of(from: &SemanticPatch, parts: &[Part], panels: [bool; 3]) -> PartialSemanticPatch {
    let mut out = PartialSemanticPatch::default();
    for &part in parts {
        for i in (0..3).filter(|&i| panels[i]) {
            out.panel_mut(i).merge(&part.on_panel(&from.panels[i]));
            if part == Part::Mix {
                out.mixer_mut().merge(&channel(i, &from.mixer));
            }
        }
        if part == Part::Modulation && panels == [true; 3] {
            out.mixer_mut().merge(&shared(&from.mixer));
        }
    }
    out
}

/// The sound `onto` with `part` as `from` has it, on `panels` alone.
pub fn take_part(from: &SemanticPatch, onto: &SemanticPatch, part: Part, panels: [bool; 3]) -> SemanticPatch {
    onto.applied(&part_of(from, &[part], panels))
}

/// `patch` without anything that would change a panel in `leave`: its own controls, its mixer
/// switch and volume, and what every panel shares.
pub fn leave_alone(patch: &PartialSemanticPatch, leave: [bool; 3]) -> PartialSemanticPatch {
    if leave == [false; 3] {
        return patch.clone();
    }
    let mut out = PartialSemanticPatch::default();
    for i in (0..3).filter(|&i| !leave[i]) {
        for part in [patch.all_panels.as_ref(), patch.panel(i)].into_iter().flatten() {
            out.panel_mut(i).merge(part);
        }
    }
    if let Some(m) = &patch.mixer {
        out.mixer = Some(PartialMixerParams {
            ch1_on: m.ch1_on.filter(|_| !leave[0]),
            ch1_volume: m.ch1_volume.filter(|_| !leave[0]),
            ch2_on: m.ch2_on.filter(|_| !leave[1]),
            ch2_volume: m.ch2_volume.filter(|_| !leave[1]),
            ch3_on: m.ch3_on.filter(|_| !leave[2]),
            ch3_volume: m.ch3_volume.filter(|_| !leave[2]),
            ..Default::default()
        });
    }
    out
}

/// One control that stands at another value in one sound than in another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    pub target: CcTarget,
    pub cc: u8,
    pub part: Part,
    /// Its value before and after, as the CC it is sent as.
    pub from: u8,
    pub to: u8,
}

impl Move {
    /// The control's table row.
    fn info(&self) -> &'static FieldInfo {
        field_of(self.target, self.cc).unwrap_or(&PANEL_FIELDS[0])
    }

    /// The control as a patch names it: `panel_1.em_attack`.
    pub fn field(&self) -> String {
        crate::policy::field_name(self.target, self.cc)
    }

    /// The control as it is printed on the synth, a temperament pot with its note.
    pub fn label(&self) -> String {
        let info = self.info();
        match info.cc.iter().position(|&c| c == self.cc) {
            Some(i) if info.cc.len() == 12 => format!("{} {}", info.label, PITCH_CLASS_NAMES[i]),
            _ => info.label.to_string(),
        }
    }

    /// The panel it changes, a mixer channel's own panel included; `None` for what every panel
    /// shares.
    pub fn panel(&self) -> Option<usize> {
        match self.target {
            CcTarget::Panel(p) => Some(usize::from(p.min(2))),
            CcTarget::Mixer => channel_of(self.cc),
        }
    }

    /// The panel's name, or `ALL` for what every panel shares.
    pub fn place(&self) -> &'static str {
        self.panel().map_or("ALL", |p| PANEL_NAMES[p])
    }

    /// `value` as the synth's own dial shows it: 0 to 10, or -5 to +5 for a dial with its zero in
    /// the middle, a switch as on or off, and a selector by its printed name.
    pub fn dial(&self, value: u8) -> String {
        let info = self.info();
        match info.codec {
            Codec::Unit => format!("{:.1}", cc_to_unit(value) * 10.0),
            Codec::Bipolar(_) => format!("{:+.1}", cc_to_bipolar(value, 5.0)),
            Codec::Switch => if cc_to_switch(value) { "on" } else { "off" }.to_string(),
            Codec::Selector(_) => match info.name {
                "sg_waveform" => SgWaveform::decode(value, info.codec).label(),
                "scale" => OctaveFootage::decode(value, info.codec).label(),
                _ => Mg1Waveform::decode(value, info.codec).label(),
            }
            .to_string(),
        }
    }

    /// `value` in the unit a patch takes it in.
    pub fn value(&self, value: u8) -> Value {
        let info = self.info();
        let round = |x: f32| json!((f64::from(x) * 1000.0).round() / 1000.0);
        match info.codec {
            Codec::Unit => round(cc_to_unit(value)),
            Codec::Bipolar(range) => round(cc_to_bipolar(value, range)),
            Codec::Switch => json!(cc_to_switch(value)),
            Codec::Selector(_) => match info.name {
                "sg_waveform" => json!(SgWaveform::decode(value, info.codec)),
                "scale" => json!(OctaveFootage::decode(value, info.codec)),
                _ => json!(Mg1Waveform::decode(value, info.codec)),
            },
        }
    }
}

/// Every control that stands elsewhere in `after` than in `before`: LEFT, CENTER, RIGHT, a mixer
/// channel with its panel, then what every panel shares.
pub fn moves(before: &HardwarePatch, after: &HardwarePatch) -> Vec<Move> {
    let mut out: Vec<Move> = after
        .diff(before)
        .filter_map(|(target, cc, to)| Some(Move { target, cc, part: Part::of(target, cc)?, from: before.get(target, cc), to }))
        .collect();
    out.sort_by_key(|m| (m.panel().unwrap_or(3), m.part));
    out
}

/// "a", "a and b", "a, b and c".
pub fn list_words(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// How many controls `moves` holds and where: "4 controls on LEFT and CENTER".
pub fn count_words(moves: &[Move]) -> String {
    let on: Vec<&str> = (0..3).filter(|&i| moves.iter().any(|m| m.panel() == Some(i))).map(|i| PANEL_NAMES[i]).collect();
    let shared = moves.iter().any(|m| m.panel().is_none()).then_some("what all three share");
    let places = list_words(&on.into_iter().chain(shared).collect::<Vec<_>>());
    match moves.len() {
        0 => "no control".to_string(),
        1 => format!("1 control on {places}"),
        n => format!("{n} controls on {places}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::PatchMetadata;

    /// Two sounds that differ in every control of every panel and of the mixer.
    fn two_sounds() -> (HardwarePatch, HardwarePatch) {
        let mut hw = [HardwarePatch::default(), HardwarePatch::default()];
        let every: Vec<(u8, u8, u8)> = HardwarePatch::default().implemented_ccs().collect();
        for (k, one) in hw.iter_mut().enumerate() {
            for (n, &(ch, cc, _)) in every.iter().enumerate() {
                let target = HardwarePatch::route_incoming(ch, cc).unwrap();
                let value = match field_of(target, cc).unwrap().codec {
                    Codec::Switch => [0, 127][k],
                    Codec::Selector(steps) => crate::codec::selector_to_cc(k as u8 + 1, steps),
                    _ => 20 + (n % 30) as u8 + 40 * k as u8,
                };
                one.set(target, cc, value);
            }
        }
        let [a, b] = hw;
        (a, b)
    }

    fn sound(hw: &HardwarePatch) -> SemanticPatch {
        SemanticPatch::from_hardware(hw)
    }

    fn hardware(s: &SemanticPatch) -> HardwarePatch {
        s.to_hardware(PatchMetadata::default())
    }

    /// Each control the synth takes over MIDI is in one part and in no other: the parts of a sound
    /// put together are the whole sound, and no two of them move the same control.
    #[test]
    fn every_control_is_in_one_part_and_in_no_other() {
        let (a, b) = two_sounds();
        let all = moves(&a, &b);
        assert_eq!(all.len(), a.implemented_ccs().count(), "the two sounds differ everywhere");
        let mut seen: Vec<(CcTarget, u8)> = Vec::new();
        for part in Part::ALL {
            let after = hardware(&take_part(&sound(&b), &sound(&a), part, [true; 3]));
            let own = moves(&a, &after);
            assert!(!own.is_empty(), "{part:?} moves something");
            for m in &own {
                assert!(!seen.contains(&(m.target, m.cc)), "{} is in two parts", m.field());
                assert_eq!(m.part, part, "{}", m.field());
                assert_eq!(m.to, b.get(m.target, m.cc), "{} comes from the other sound", m.field());
                seen.push((m.target, m.cc));
            }
        }
        assert_eq!(seen.len(), all.len(), "the parts together are the whole sound");
        assert!(hardware(&sound(&a).applied(&part_of(&sound(&b), &Part::ALL, [true; 3]))).same_sound(&b));
    }

    /// The parts by name, as the player means them. A control moved from one list to another
    /// changes what "keep the attack" does, so the lists are written out here once more.
    #[test]
    fn the_attack_is_one_knob_and_the_filter_four() {
        let (a, b) = two_sounds();
        let names = |part| {
            let after = hardware(&take_part(&sound(&b), &sound(&a), part, [true, false, false]));
            let mut n: Vec<&str> = moves(&a, &after).iter().map(|m| m.info().name).collect();
            n.sort_unstable();
            n.dedup();
            n
        };
        assert_eq!(names(Part::Attack), ["em_attack"]);
        assert_eq!(names(Part::Envelope), ["em_decay", "em_release", "em_sustain"]);
        assert_eq!(names(Part::Filter), ["cutoff", "expand", "kbd_filter_balance", "peak"]);
        assert_eq!(names(Part::Resonance), ["reso_1", "reso_2", "reso_3", "reso_intensity"]);
        assert_eq!(names(Part::Tone), ["sg_pwm_intensity", "sg_waveform"]);
        assert_eq!(names(Part::Tuning), ["coarse_semitones", "fine_cents", "scale", "temperament_cents"]);
        assert_eq!(names(Part::Mix), ["ch1_on", "ch1_volume", "kbd_volume_balance"]);
        assert_eq!(names(Part::Modulation).len(), 13);
    }

    /// A part kept on LEFT and CENTER leaves every control that reaches RIGHT, its mixer channel
    /// and what the panels share included.
    #[test]
    fn a_part_on_two_panels_leaves_the_third_whole() {
        let (a, b) = two_sounds();
        for part in Part::ALL {
            let after = hardware(&take_part(&sound(&b), &sound(&a), part, [true, true, false]));
            let moved = moves(&a, &after);
            assert!(!moved.is_empty() && moved.iter().all(|m| matches!(m.panel(), Some(0 | 1))), "{part:?}");
        }
        let whole = hardware(&take_part(&sound(&b), &sound(&a), Part::Modulation, [true; 3]));
        assert_eq!(moves(&a, &whole).iter().filter(|m| m.panel().is_none()).count(), 6, "with all three panels the shared ones come too");
    }

    /// Whatever a patch names, by panel, for all panels or on the mixer, a panel left alone stays
    /// as it is and the others get all of it.
    #[test]
    fn a_panel_left_alone_stays_whatever_the_patch_names() {
        let (a, b) = two_sounds();
        let mut patch = part_of(&sound(&b), &Part::ALL, [true; 3]);
        patch.all_panels = Some(PartialPanelParams { cutoff: Some(0.9), ..Default::default() });
        patch.panel_1 = None;
        let after = hardware(&sound(&a).applied(&leave_alone(&patch, [false, false, true])));
        let moved = moves(&a, &after);
        assert!(moved.iter().all(|m| matches!(m.panel(), Some(0 | 1))), "RIGHT and what is shared stay");
        let left: Vec<String> = moved.iter().filter(|m| m.target == CcTarget::Panel(0)).map(Move::field).collect();
        assert_eq!(left, ["panel_1.cutoff"], "all_panels still reaches LEFT");
        let on_center = |list: &[Move]| list.iter().filter(|m| m.panel() == Some(1)).count();
        assert_eq!(on_center(&moved), on_center(&moves(&a, &b)), "CENTER gets all of it");
        assert_eq!(leave_alone(&patch, [false; 3]), patch);
        let none = hardware(&sound(&a).applied(&leave_alone(&patch, [true; 3])));
        assert!(none.same_sound(&a), "with every panel left alone nothing moves");
    }

    #[test]
    fn a_move_reads_as_the_dial_and_as_the_patch() {
        let m = |target, cc, from, to| Move { target, cc, part: Part::of(target, cc).unwrap(), from, to };
        let attack = m(CcTarget::Panel(1), crate::cc::panel::EM_ATTACK, 0, 127);
        assert_eq!((attack.field().as_str(), attack.place()), ("panel_2.em_attack", "CENTER"));
        assert_eq!((attack.dial(0), attack.dial(127)), ("0.0".into(), "10.0".into()));
        assert_eq!(attack.value(127), json!(1.0));
        let scale = m(CcTarget::Panel(0), crate::cc::panel::SG_SCALE, 42, 85);
        assert_eq!((scale.dial(42), scale.value(85)), ("8'".into(), json!("ft4")));
        let fine = m(CcTarget::Panel(0), crate::cc::panel::SG_FINE, 64, 127);
        assert_eq!((fine.dial(64), fine.dial(127), fine.value(127)), ("+0.0".into(), "+5.0".into(), json!(100.0)));
        let pot = m(CcTarget::Panel(2), crate::cc::panel::TEMPERAMENT[6], 64, 70);
        assert_eq!((pot.label().as_str(), pot.part), ("TEMPERAMENT F#", Part::Tuning));
        let volume = m(CcTarget::Mixer, mixer::CH_VOLUME[2], 10, 20);
        assert_eq!((volume.place(), volume.part), ("RIGHT", Part::Mix));
        let clock = m(CcTarget::Mixer, mixer::SH_CLOCK, 10, 20);
        assert_eq!((clock.place(), clock.part, clock.panel()), ("ALL", Part::Modulation, None));
        assert_eq!(count_words(&[]), "no control");
        assert_eq!(count_words(&[attack]), "1 control on CENTER");
        assert_eq!(count_words(&[scale, attack, volume, clock]), "4 controls on LEFT, CENTER, RIGHT and what all three share");
    }
}
