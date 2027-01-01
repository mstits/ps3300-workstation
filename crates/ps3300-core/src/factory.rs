//! The factory presets, defined in code (the classics here, the console set
//! as JSON sources in `src/console/`, the genre set in `src/genre/`, the set matched to
//! recordings in `src/matched/`). `presets/*.json` is
//! generated from here (`cargo run -p ps3300-core --example export_factory`)
//! and a test keeps the files and this module identical.

use crate::cables::{JackId, VirtualCable};
use crate::codec::{Mg1Waveform, OctaveFootage, SgWaveform};
use crate::preset::{Candidate, LibraryError, PRESET_FORMAT, PRESET_VERSION, PresetFile, PresetSummary, resolve};
use crate::profile::PresetTuning;
use crate::scala::Temperament;
use crate::semantic::{PartialMixerParams, PartialPanelParams, PartialSemanticPatch, SemanticPatch};
use crate::trajectory::{EasingCurve, NoteAction, NoteCluster, NoteSwoop, TrajectoryKeyframe, TrajectoryNoteEvent, TrajectorySpec};

pub const PURE_SINE_FILE: &str = "01_Pure_Filtered_Sine.ps3300.json";
pub const JUMP_BRASS_FILE: &str = "02_Fading_Poly_Brass.ps3300.json";
pub const UFO_HOVER_FILE: &str = "03_Classic_UFO_Hover_FX.ps3300.json";
pub const FORMANT_CHOIR_FILE: &str = "04_Slow_Vowel_Choir.ps3300.json";
pub const CLUSTER_TO_CHORD_FILE: &str = "05_Cluster_to_Chord_Trajectory.json";
pub const TRANCE_LEAD_FILE: &str = "06_Trance_Lead.ps3300.json";
pub const RAVE_SWOOP_FILE: &str = "07_Rave_Swoop_Lead.ps3300.json";
pub const PULSE_SEQUENCE_FILE: &str = "08_Brightening_Pulse_Sequence_Trajectory.json";
pub const MELLOW_BRASS_FILE: &str = "09_Mellow_Swell_Brass.ps3300.json";

/// The pulse sequence, written for this preset: each key with its length in sixteenths, two bars
/// of six notes. 8' sounds an octave below the key. The lengths 3 3 2 4 2 2 lean on the offbeats,
/// and the second bar answers lower except on its long note.
pub const SEQUENCE_NOTES: [(u8, u64); 12] =
    [(74, 3), (69, 3), (65, 2), (67, 4), (72, 2), (64, 2), (70, 3), (65, 3), (62, 2), (69, 4), (67, 2), (60, 2)];
/// Sixteenth notes at 96 BPM, in microseconds.
pub const SEQUENCE_STEP_US: u64 = 156_250;
/// Times round the two bars.
pub const SEQUENCE_CYCLES: u64 = 5;

/// The chord the cluster opens into: E flat major with its seventh, ninth and sixth, voiced
/// Eb Bb F G C D G and spread by the panel footages from Eb1 (RIGHT at 16') to G5.
pub const LANDING_CHORD: [u8; 7] = [51, 58, 65, 67, 72, 74, 79];
/// Opening cluster D4 to A4: 294 to 440 Hz at 4'.
pub const OPENING_CLUSTER: [u8; 8] = [62, 63, 64, 65, 66, 67, 68, 69];

// Measured on a PS-3300 FS on 2026-12-08 (reference/measured-response.md):
// 4' sounds at the MIDI note, 8' an octave below, 16' two below. EM times are
// steep above 0.5 (attack 0.4 = 35 ms, 0.6 = 250 ms, 0.8 = 1.3 s). EXPAND
// closes the filter as the envelope falls, so it needs a high CUTOFF. MG1
// pitch depth 0.03 is already +/-130 cents. Resonator peak is about
// 10^(1.74 + 2.25 x) Hz and needs INT 0.75 or more to be heard.

fn preset(name: &str, category: &str, tags: &[&str], description: &str, partial: &PartialSemanticPatch) -> PresetFile {
    PresetFile {
        format: PRESET_FORMAT.into(),
        version: PRESET_VERSION,
        name: name.into(),
        description: description.into(),
        category: category.into(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        patch: SemanticPatch::default().applied(partial).quantized(),
        cables: Vec::new(),
        program_slot: None,
        trajectory: None,
        note_swoop: None,
        tuning: None,
        verified_against: None,
    }
}

/// Every panel control at a neutral setting, so a preset never inherits a
/// default it did not choose.
fn neutral() -> PartialPanelParams {
    PartialPanelParams {
        sg_waveform: Some(SgWaveform::Sawtooth),
        sg_pwm_intensity: Some(0.5),
        fine_cents: Some(0.0),
        coarse_semitones: Some(0.0),
        scale: Some(OctaveFootage::Ft4),
        sg_mod_reverse: Some(false),
        sg_mod_on: Some(false),
        sg_mod_mg1: Some(0.0),
        sg_mod_ext: Some(0.0),
        cutoff: Some(1.0),
        peak: Some(0.0),
        kbd_filter_balance: Some(0.0),
        expand: Some(0.0),
        cutoff_mod_on: Some(false),
        cutoff_mod_mg1: Some(0.0),
        cutoff_mod_ext: Some(0.0),
        em_attack: Some(0.0),
        em_decay: Some(1.0),
        em_sustain: Some(1.0),
        em_release: Some(0.3),
        kbd_volume_balance: Some(0.0),
        reso_intensity: Some(0.0),
        reso_mg2_mod_on: Some(false),
        amp_mod: Some(0.0),
        amp_mod_on: Some(false),
        mg1_waveform: Some(Mg1Waveform::Triangle),
        temperament_cents: Some([0.0; 12]),
        ..Default::default()
    }
}

fn volumes(v: [f32; 3]) -> PartialMixerParams {
    PartialMixerParams {
        ch1_on: Some(true),
        ch2_on: Some(true),
        ch3_on: Some(true),
        ch1_volume: Some(v[0]),
        ch2_volume: Some(v[1]),
        ch3_volume: Some(v[2]),
        ..Default::default()
    }
}

fn round2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

fn drift(seed: u32, max_cents: f32, panel: usize) -> [f32; 12] {
    Temperament::Vintage1977Drift { seed, max_cents }.offsets(0, panel).map(round2)
}

pub fn pure_filtered_sine() -> PresetFile {
    let p = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            sg_waveform: Some(SgWaveform::Triangle),
            kbd_filter_balance: Some(-0.5),
            cutoff: Some(0.13),
            em_attack: Some(0.2),
            em_release: Some(0.5),
            ..neutral()
        }),
        mixer: Some(PartialMixerParams {
            ch1_on: Some(true),
            ch2_on: Some(false),
            ch3_on: Some(false),
            ch1_volume: Some(0.85),
            ..Default::default()
        }),
        ..Default::default()
    };
    preset(
        "Pure Filtered Sine",
        "Fundamentals",
        &["sine", "triangle", "single-panel"],
        "The PS-3300 has no sine oscillator, so this filters a triangle at 4' (concert pitch). CUTOFF \
         0.13 with KBD FILTER BALANCE -0.5 holds the 3rd harmonic 33 to 50 dB under the fundamental \
         from C3 to C7, measured on the hardware; a raw triangle has it at -19 dB. Negative balance \
         keeps the low keys from going quiet. LEFT panel only.",
        &p,
    )
}

/// A bright polysynth brass that dies away while held: one sawtooth in 4-voice
/// unison over 9 cents, low-pass at 85% with 25% resonance and no filter
/// envelope, amp attack 0, decay 10 s, sustain 0, release 80 ms. Each value
/// below was matched on the hardware (reference/measured-response.md).
pub fn fading_poly_brass() -> PresetFile {
    let mut p = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            // -6 dB near 7 kHz on C4, like 85% on the recipe's filter. No envelope on the filter.
            cutoff: Some(0.62),
            peak: Some(0.3),
            expand: Some(0.0),
            em_attack: Some(0.0),
            // Sustain 0 with the longest decay: -5 dB at 1 s, -12 dB at 3.5 s while held.
            em_decay: Some(1.0),
            em_sustain: Some(0.0),
            // About 80 ms to silence.
            em_release: Some(0.35),
            // 8' sounds an octave below the key, so the PS-3010's C3 to C7 reaches
            // a left-hand C2 bass. Play a part an octave higher than written.
            scale: Some(OctaveFootage::Ft8),
            // Three resonator bands at 2.2, 3 and 4 kHz lift the presence region that
            // polysynth brass has and a plain sawtooth lacks. CUTOFF alone did not move it.
            reso_intensity: Some(0.65),
            reso_1: Some(reso_for_hz(2200.0)),
            reso_2: Some(reso_for_hz(3000.0)),
            reso_3: Some(reso_for_hz(4000.0)),
            ..neutral()
        }),
        mixer: Some(volumes([0.68, 0.68, 0.68])),
        ..Default::default()
    };
    // Three panels stand in for the unison voices: 9 cents end to end, plus a
    // little drift on every pot so each note beats at its own rate.
    for (i, fine) in [-4.5, 0.0, 4.5].into_iter().enumerate() {
        let panel = p.panel_mut(i);
        panel.fine_cents = Some(fine);
        panel.temperament_cents = Some(drift(1984, 2.0, i));
    }
    preset(
        "Fading Poly Brass",
        "Brass",
        &["80s", "rock", "polysynth", "unison"],
        "A bright polysynth brass: a detuned sawtooth with no filter sweep that slowly dies away while \
         held. Three sawtooth panels at 8' spread over 9 cents stand in for a 4-voice unison. 8' sounds \
         an octave below the key, so play a part an octave higher than written; the C3 key gives a \
         left-hand C2 bass. CUTOFF 0.62 keeps it bright, and the resonator at intensity 0.65 with bands \
         at 2.2, 3 and 4 kHz adds presence. Attack 0, DECAY 1.0 with SUSTAIN 0 fades the chord (-5 dB at \
         1 s, -12 dB at 3.5 s); release 0.35 is about 80 ms. There is no reverb on the synth: add a \
         medium room after it.",
        &p,
    )
}

/// A plucked trance lead: a sawtooth plus a quieter square 31 semitones up,
/// low-pass at 2.4 kHz with some resonance, and an amp envelope that falls
/// about 11 dB in 80 ms and then holds. Built to feed a fuzz, which the synth
/// does not have. Values matched on the hardware
/// (reference/measured-response.md).
pub fn trance_lead() -> PresetFile {
    let mut p = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            // -6 dB at 2.4 kHz on the B5 key.
            cutoff: Some(0.21),
            peak: Some(0.45),
            expand: Some(0.0),
            em_attack: Some(0.0),
            // The pluck: down about 11 dB within 80 ms, then held at SUSTAIN 0.15.
            // After a hard fuzz this is about 10 dB. SUSTAIN 0 dies away.
            em_decay: Some(0.15),
            em_sustain: Some(0.15),
            // Silent within 40 ms of key-off.
            em_release: Some(0.1),
            ..neutral()
        }),
        // The square at 0.35: at equal level it poked out at the 6th harmonic once distorted.
        mixer: Some(PartialMixerParams { ch2_on: Some(false), ..volumes([0.68, 0.0, 0.35]) }),
        ..Default::default()
    };
    // LEFT: the sawtooth at 8', an octave below the key.
    let left = p.panel_mut(0);
    left.sg_waveform = Some(SgWaveform::Sawtooth);
    left.scale = Some(OctaveFootage::Ft8);
    // RIGHT: the 50% rectangle at 2' plus a fifth, 31 semitones above the saw.
    let right = p.panel_mut(2);
    right.sg_waveform = Some(SgWaveform::Rectangle1);
    right.scale = Some(OctaveFootage::Ft2);
    right.coarse_semitones = Some(7.0);
    preset(
        "Trance Lead",
        "Lead",
        &["trance", "90s", "pluck", "for-fuzz"],
        "A plucked trance lead built to go through a fuzz or overdrive; dry it sounds thin. LEFT is the \
         sawtooth at 8'; RIGHT the 50% rectangle (REC 1) at 2' with COARSE +7, 31 semitones above, at \
         lower level; CENTER off. 8' sounds an octave below the key. CUTOFF 0.21 (about 2.4 kHz on the B5 \
         key), PEAK 0.45. Each note is a pluck: attack 0, DECAY 0.15 to SUSTAIN 0.15 (down about 11 dB in \
         80 ms, then held), release 0.1. Play 16ths legato. For a gritty, lo-fi edge put a bitcrusher \
         (8 bits, about 8 kHz) before the fuzz.",
        &p,
    )
}

/// The swirling rave lead that swoops down onto each note: three PWM panels an
/// octave or two apart, each with its own MG2 rate for the swirl, slow MG1
/// vibrato on each for the chorus, and a [`NoteSwoop`] on COARSE for the fall.
/// Matched against a recording of a synth playing such a lead
/// (reference/measured-response.md).
pub fn rave_swoop() -> PresetFile {
    let mut p = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            sg_waveform: Some(SgWaveform::Pwm),
            sg_pwm_intensity: Some(0.8),
            cutoff: Some(0.72),
            peak: Some(0.2),
            expand: Some(0.0),
            em_attack: Some(0.2),
            em_decay: Some(1.0),
            em_sustain: Some(1.0),
            em_release: Some(0.35),
            // Chorus: about +/-4 cents of slow triangle vibrato, a different rate per panel.
            sg_mod_on: Some(true),
            sg_mod_mg1: Some(0.012),
            mg1_waveform: Some(Mg1Waveform::Triangle),
            ..neutral()
        }),
        mixer: Some(volumes([0.75, 0.5, 0.45])),
        ..Default::default()
    };
    // 16' carries the note, 8' and 2' stack octaves over it, as the recording's
    // strong 2nd, 4th and 8th harmonics show. MG2 near 3, 7 and 8 Hz drives each
    // panel's PWM at its own rate; MG1 near 0.5 to 0.8 Hz drifts each one's pitch.
    for (i, (scale, fine, mg1, mg2)) in [
        (OctaveFootage::Ft16, -7.0, 0.18, 0.15),
        (OctaveFootage::Ft8, 0.0, 0.22, 0.36),
        (OctaveFootage::Ft2, 7.0, 0.26, 0.42),
    ]
    .into_iter()
    .enumerate()
    {
        let panel = p.panel_mut(i);
        panel.scale = Some(scale);
        panel.fine_cents = Some(fine);
        panel.mg1_freq = Some(mg1);
        panel.mg2_freq = Some(mg2);
    }
    let mut f = preset(
        "Rave Swoop Lead",
        "Lead",
        &["rave", "90s", "pwm", "swoop"],
        "The swirling rave lead that swoops down onto each note. Three PWM panels: LEFT \
         at 16' carries the note (the C#4 key sounds C#2), CENTER at 8' and RIGHT at 2' stack octaves over \
         it. Each panel's PWM runs from its own MG2 (about 3, 7 and 8 Hz) for the swirl, and slow MG1 \
         vibrato at a different rate on each, plus +/-7 cents of detune, makes the chorus. The swoop is \
         virtual: on every note the workstation sends, it starts COARSE 6.5 semitones high and glides it \
         down onto the note, most of the way in 0.5 s and settled by 1 s. No cords. Keys played on the \
         synth itself do not swoop. Against a recording of a synth playing such a lead, harmonics 2 to 16 \
         sit about 3 to 4 dB from it.",
        &p,
    );
    // Fitted to the recording's first note: +6.5 semitones falling as (1 - t)^2 over 1.1 s.
    f.note_swoop = Some(NoteSwoop { semitones: 6.5, time_ms: 1100, easing: EasingCurve::EaseOutQuad });
    f
}

pub fn classic_ufo_hover() -> PresetFile {
    let mut p = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            sg_waveform: Some(SgWaveform::Pwm),
            sg_pwm_intensity: Some(0.7),
            scale: Some(OctaveFootage::Ft8),
            sg_mod_on: Some(true),
            // CC 4. CC 3 measured only +/-20 cents; this knob is steep near zero.
            sg_mod_mg1: Some(0.032),
            cutoff: Some(0.55),
            peak: Some(0.2),
            reso_intensity: Some(0.8),
            reso_mg2_mod_on: Some(true),
            reso_1: Some(0.45),
            reso_2: Some(0.6),
            reso_3: Some(0.75),
            em_attack: Some(0.6),
            em_release: Some(0.72),
            ..neutral()
        }),
        mixer: Some(PartialMixerParams { sh_clock: Some(0.55), ..volumes([0.7, 0.7, 0.7]) }),
        ..Default::default()
    };
    for (i, (coarse, mg1, mg2)) in [(0.0, 0.42, 0.02), (0.15, 0.46, 0.03), (-0.15, 0.5, 0.045)].into_iter().enumerate() {
        let panel = p.panel_mut(i);
        panel.coarse_semitones = Some(coarse);
        panel.mg1_freq = Some(mg1);
        panel.mg2_freq = Some(mg2);
    }
    p.panel_mut(1).sg_mod_ext = Some(0.15);
    let mut f = preset(
        "Classic UFO Hover FX",
        "FX",
        &["sci-fi", "pwm", "sample-and-hold", "cables"],
        "Three PWM panels at 8' a fraction of a semitone apart, each warbled by MG1 at about 6, 7 and 9 Hz \
         and roughly +/-100 cents (MG1 depth 0.032; this knob is steep near zero). MG2 at \
         0.5 to 1.1 Hz sweeps the resonators so the three panels phase against each other. Patch LEFT \
         MG1 OUT into S&H INPUT and S&H OUT 1 into the CENTER EXTERNAL FREQUENCY CONTROL jack for \
         stepped random telemetry.",
        &p,
    );
    f.cables.push(VirtualCable {
        id: "cable-1".into(),
        ..VirtualCable::new(
            JackId::SampleHoldOut1,
            JackId::ExtFreqControl(2),
            "Stepped random pitch on the CENTER panel (EXT INT 0.15)",
        )
        .with_color("#3a8fe0")
    });
    f.cables.push(VirtualCable {
        id: "cable-2".into(),
        ..VirtualCable::new(
            JackId::Mg1Out(1),
            JackId::SampleHoldIn,
            "Feeds the S&H: it samples LEFT MG1 at its own clock, so the steps wander instead of repeating",
        )
        .with_color("#e0c23a")
    });
    f
}

/// Resonator setting for a formant frequency in Hz, from the measured law
/// f = 10^(1.74 + 2.25 x).
fn reso_for_hz(hz: f32) -> f32 {
    round2(((hz.log10() - 1.74) / 2.25).clamp(0.0, 1.0))
}

pub fn slow_vowel_choir() -> PresetFile {
    // "ah": F1 750 Hz, F2 1150 Hz, F3 2600 Hz.
    let mut p = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            cutoff: Some(0.35),
            peak: Some(0.1),
            reso_intensity: Some(0.88),
            reso_1: Some(reso_for_hz(750.0)),
            reso_2: Some(reso_for_hz(1150.0)),
            reso_3: Some(reso_for_hz(2600.0)),
            em_attack: Some(0.66),
            em_release: Some(0.68),
            ..neutral()
        }),
        mixer: Some(volumes([0.68, 0.68, 0.55])),
        ..Default::default()
    };
    for i in 0..3 {
        p.panel_mut(i).temperament_cents = Some(drift(1977, 3.0, i));
    }
    p.panel_mut(0).fine_cents = Some(-6.0);
    p.panel_mut(1).fine_cents = Some(6.0);
    let low = p.panel_mut(2);
    low.sg_waveform = Some(SgWaveform::Pwm);
    low.scale = Some(OctaveFootage::Ft8);
    low.sg_pwm_intensity = Some(0.6);
    low.mg2_freq = Some(0.03);
    preset(
        "Slow Vowel Choir",
        "Choir",
        &["formant", "resonator", "pad"],
        "The 3-band resonators tuned as an 'ah' vowel (750, 1150 and 2600 Hz) at INT 0.88, where they \
         lift the formants about 12 dB. LEFT and CENTER are sawtooth at 4' detuned -6 and +6 cents; \
         RIGHT is PWM an octave down, moved by MG2 at about 0.8 Hz, for the ensemble shimmer. Attack \
         0.66 swells over about 1 s and release 0.68 fades over about 0.7 s. No pitch vibrato: MG1 \
         is too coarse at small depths to sound natural here.",
        &p,
    )
}

/// A scattered cluster that opens into [`LANDING_CHORD`] one panel at a time: LEFT lands at 7 s,
/// CENTER at 9.1 s, and RIGHT swells in under them and lands at 11.2 s.
pub fn cluster_to_chord_trajectory() -> TrajectorySpec {
    let scales = [OctaveFootage::Ft4, OctaveFootage::Ft4, OctaveFootage::Ft16];
    let mut cluster = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            sg_mod_on: Some(true),
            mg1_waveform: Some(Mg1Waveform::PinkNoise),
            mg1_freq: Some(0.25),
            sg_mod_mg1: Some(0.025),
            cutoff: Some(0.5),
            em_attack: Some(0.75),
            em_release: Some(0.75),
            ..neutral()
        }),
        // Every volume of the gesture leaves room under the level guard: 36 voices line up
        // differently each time, and at 0.78 / 0.8 one take peaked at -2.3 dBFS, over the guard's
        // -3. At these four takes peaked at -8.4 to -9.8 (2026-12-18).
        mixer: Some(volumes([0.38, 0.38, 0.0])),
        ..Default::default()
    };
    for (i, (scale, coarse, fine)) in [(scales[0], -5.0, 30.0), (scales[1], 3.0, -50.0), (scales[2], 7.0, 0.0)].into_iter().enumerate() {
        let panel = cluster.panel_mut(i);
        panel.scale = Some(scale);
        panel.coarse_semitones = Some(coarse);
        panel.fine_cents = Some(fine);
        panel.temperament_cents = Some(drift(3300, 90.0, i));
    }

    let just_e_flat = Temperament::JustIntonationMajor.offsets(3, 0).map(round2);
    let land = |i: usize, fine: f32, volume: f32| {
        let mut p = PartialSemanticPatch::default();
        *p.panel_mut(i) = PartialPanelParams {
            sg_mod_mg1: Some(0.0),
            cutoff: Some(0.8),
            coarse_semitones: Some(0.0),
            fine_cents: Some(fine),
            temperament_cents: Some(just_e_flat),
            ..Default::default()
        };
        let mut mixer = PartialMixerParams::default();
        *[&mut mixer.ch1_volume, &mut mixer.ch2_volume, &mut mixer.ch3_volume][i] = Some(volume);
        p.mixer = Some(mixer);
        p
    };
    let kf = |time_norm: f32, patch_target: PartialSemanticPatch| TrajectoryKeyframe {
        time_norm,
        easing: EasingCurve::EaseInOutCubic,
        patch_target,
        note_events: vec![],
        physical: None,
    };
    let hold = PartialSemanticPatch {
        mixer: Some(PartialMixerParams {
            ch1_volume: Some(0.5),
            ch2_volume: Some(0.5),
            ch3_volume: Some(0.52),
            ..Default::default()
        }),
        ..Default::default()
    };

    TrajectorySpec {
        name: "Cluster to Chord".into(),
        duration_ms: 14_000,
        keyframes: vec![
            TrajectoryKeyframe {
                time_norm: 0.0,
                easing: EasingCurve::Linear,
                patch_target: cluster.clone(),
                note_events: vec![NoteCluster { notes: OPENING_CLUSTER.to_vec(), velocity: 100, action: NoteAction::Hold }],
                physical: None,
            },
            TrajectoryKeyframe {
                time_norm: 0.25,
                easing: EasingCurve::Linear,
                patch_target: PartialSemanticPatch::default(),
                note_events: vec![
                    NoteCluster { notes: OPENING_CLUSTER.to_vec(), velocity: 100, action: NoteAction::Release },
                    NoteCluster { notes: LANDING_CHORD.to_vec(), velocity: 100, action: NoteAction::Hold },
                ],
                physical: None,
            },
            kf(0.5, land(0, -4.0, 0.46)),
            kf(0.65, land(1, 4.0, 0.46)),
            kf(0.8, land(2, 0.0, 0.48)),
            TrajectoryKeyframe { time_norm: 1.0, easing: EasingCurve::Linear, patch_target: hold, note_events: vec![], physical: None },
        ],
        audition_notes: vec![],
        release_notes_at_end: true,
    }
}

pub fn cluster_to_chord() -> PresetFile {
    let traj = cluster_to_chord_trajectory();
    let start = traj.keyframes[0].patch_target.clone();
    let mut f = preset(
        "Cluster to Chord",
        "Trajectory",
        &["cinematic", "microtuning", "cluster"],
        "14-second gesture. 0 to 3.5 s: a cluster D4 to A4 (294 to 440 Hz) fades in with all 36 \
         temperament pots scattered up to +/-90 cents and pink-noise pitch wander. At 3.5 s it crossfades \
         into a wide E flat major chord with its sixth, seventh and ninth, and the panels come home to it \
         one at a time, each opening its filter and settling into just intonation on E flat: LEFT glides \
         up and lands at 7 s, CENTER glides down and lands at 9.1 s, and RIGHT at 16' swells in while it \
         falls a fifth and lands at 11.2 s on a low E flat (Eb1). The chord, Eb1 to G5, holds to 14 s.",
        &start,
    );
    f.trajectory = Some(traj);
    f
}

/// [`SEQUENCE_NOTES`] over a filter that opens: two detuned pulse oscillators
/// an octave apart with the upper one louder, a low-pass with no resonance,
/// and a filter envelope whose depth grows over the run.
pub fn pulse_sequence_trajectory() -> TrajectorySpec {
    let mut start = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            cutoff: Some(0.2),
            peak: Some(0.0),
            // Low notes darker than high ones, as with key tracking on.
            kbd_filter_balance: Some(0.2),
            expand: Some(0.0),
            em_attack: Some(0.0),
            em_decay: Some(0.25),
            em_sustain: Some(0.5),
            em_release: Some(0.15),
            ..neutral()
        }),
        mixer: Some(volumes([0.5, 0.7, 0.0])),
        ..Default::default()
    };
    // LEFT: square at 8', an octave below the key. CENTER: narrower pulse an octave
    // up and louder. RIGHT: square at 16', the octave-down layer near the end.
    for (i, (wave, scale, fine)) in [
        (SgWaveform::Rectangle1, OctaveFootage::Ft8, -6.0),
        (SgWaveform::Rectangle2, OctaveFootage::Ft4, 6.0),
        (SgWaveform::Rectangle1, OctaveFootage::Ft16, 0.0),
    ]
    .into_iter()
    .enumerate()
    {
        let panel = start.panel_mut(i);
        panel.sg_waveform = Some(wave);
        panel.scale = Some(scale);
        panel.fine_cents = Some(fine);
    }
    // The envelope depth grows: the peak gets brighter while EXPAND pulls the
    // tail of each note back down, so it turns brighter and more percussive.
    // Measured: EXPAND 0.5 alone costs about 10 dB above 1 kHz at the note
    // head, so cutoff has to rise faster than it would without it.
    let filter = |cutoff: f32, expand: f32| PartialPanelParams { cutoff: Some(cutoff), expand: Some(expand), ..Default::default() };
    let deeper = PartialSemanticPatch { all_panels: Some(filter(0.45, 0.5)), ..Default::default() };
    let deepest = PartialSemanticPatch {
        all_panels: Some(filter(0.62, 0.8)),
        mixer: Some(PartialMixerParams { ch3_volume: Some(0.45), ..Default::default() }),
        ..Default::default()
    };

    let phrase: u64 = SEQUENCE_NOTES.iter().map(|&(_, sixteenths)| sixteenths).sum();
    let duration_ms = (SEQUENCE_CYCLES * phrase * SEQUENCE_STEP_US).div_ceil(1000);
    let at = |us: u64| us as f32 / (duration_ms * 1000) as f32;
    let mut audition_notes = Vec::new();
    let mut on = 0;
    for (note, sixteenths) in (0..SEQUENCE_CYCLES).flat_map(|_| SEQUENCE_NOTES) {
        let length = sixteenths * SEQUENCE_STEP_US;
        audition_notes.push(TrajectoryNoteEvent { time_norm: at(on), notes: vec![note], velocity: 100, action: NoteAction::Hold, panel: None });
        // 90% gate: nearly legato, with a gap so each note re-triggers the envelope.
        audition_notes.push(TrajectoryNoteEvent {
            time_norm: at(on + length * 9 / 10),
            notes: vec![note],
            velocity: 100,
            action: NoteAction::Release,
            panel: None,
        });
        on += length;
    }
    let kf = |time_norm: f32, patch_target: PartialSemanticPatch| TrajectoryKeyframe {
        time_norm,
        easing: EasingCurve::Linear,
        patch_target,
        note_events: vec![],
        physical: None,
    };
    TrajectorySpec {
        name: "Brightening Pulse Sequence".into(),
        duration_ms,
        keyframes: vec![
            kf(0.0, start),
            kf(0.6, deeper),
            // The octave-down layer stays silent until here, then fades in with the deepest envelope.
            kf(0.7, PartialSemanticPatch { mixer: Some(PartialMixerParams { ch3_volume: Some(0.0), ..Default::default() }), ..Default::default() }),
            kf(0.9, deepest),
            kf(1.0, PartialSemanticPatch::default()),
        ],
        audition_notes,
        release_notes_at_end: true,
    }
}

pub fn brightening_pulse_sequence() -> PresetFile {
    let traj = pulse_sequence_trajectory();
    let start = traj.keyframes[0].patch_target.clone();
    let mut f = preset(
        "Brightening Pulse Sequence",
        "Trajectory",
        &["synthwave", "sequence", "pulse"],
        "An original two-bar sequence in D minor, played by the workstation: D4 A3 F3 G3 C4 E3, answered \
         by Bb3 F3 D3 A3 G3 C3, with long and short notes of 3 3 2 4 2 2 sixteenths at 96 BPM, five times \
         round, 25 s. A square at 8' and a louder, narrower pulse at 4' detuned +/-6 cents, low-pass with \
         no resonance. The filter envelope deepens across the run (cutoff and EXPAND rise together), so the line gets \
         brighter and more percussive, and a square an octave down fades in near the end.",
        &start,
    );
    f.trajectory = Some(traj);
    f
}

/// A mellow brass lead with a slow swell, fitted to a recording of a polysynth
/// (G#5, F5, F#5, B4 held notes). The tone is not a bright sawtooth: h2 about
/// -17 dB, h3 -25, h4 -34 under the fundamental. Three triangles at cutoff
/// 0.32 measured within about 4 dB per harmonic; sawtooths were 8 dB too
/// bright at h2 and h3 at any cutoff.
pub fn mellow_swell_brass() -> PresetFile {
    let mut p = PartialSemanticPatch {
        all_panels: Some(PartialPanelParams {
            sg_waveform: Some(SgWaveform::Triangle),
            // 4': the key sounds at its own pitch, so G#5 is key 80 as written.
            scale: Some(OctaveFootage::Ft4),
            cutoff: Some(0.3),
            peak: Some(0.0),
            expand: Some(0.0),
            // Notes swell in over about 0.6 to 1 s, then hold.
            em_attack: Some(0.63),
            em_decay: Some(1.0),
            em_sustain: Some(0.9),
            // About 700 ms to silence.
            em_release: Some(0.72),
            // Vibrato: the recording has 4 to 5 Hz at +/-7 to 14 cents. MG1 0.4 measured
            // 4.4 Hz. Depth is set per panel below.
            sg_mod_on: Some(true),
            mg1_waveform: Some(Mg1Waveform::Triangle),
            mg1_freq: Some(0.4),
            ..neutral()
        }),
        // RIGHT at 0.37: measure with reference_wav reads the octave below at -14 to -15 dB on G#5, F5
        // and F#5, within 2 dB of the recording (0.3 was 6 to 7 dB short). B4, where the
        // recording has it at -20 dB, comes out about 5 dB over; one mixer level cannot fit both.
        mixer: Some(volumes([0.7, 0.7, 0.37])),
        ..Default::default()
    };
    // LEFT and CENTER: two layers 10 cents apart. RIGHT: the octave below that
    // follows every note on the recording (14 to 22 dB down), the depth.
    // MG1 depth per panel: each depth pot has its own dead zone near zero. Measured alone, in
    // CC steps 1 / 2 / 3: LEFT +/-4 / 28 / over 50 cents, CENTER 0 / 3 / 21, RIGHT 1 / 12 / over 50.
    // Steps 1 / 3 / 2 together swing 67 to 74 cents peak to peak on F5 and F#5, as the recording does.
    for (i, (fine, depth)) in [(-5.0, 1.0), (5.0, 3.0), (0.0, 2.0)].into_iter().enumerate() {
        p.panel_mut(i).fine_cents = Some(fine);
        p.panel_mut(i).sg_mod_mg1 = Some(depth / 127.0);
    }
    p.panel_mut(2).scale = Some(OctaveFootage::Ft8);
    preset(
        "Mellow Swell Brass",
        "Brass",
        &["polysynth", "vibrato", "80s"],
        "A mellow brass lead with a slow swell, fitted to a recording of a polysynth. Not buzzy: two triangle panels at 4' (keys sound as written) detuned \
         +/-5 cents, plus a quiet triangle an octave below that gives the depth, low-pass at 0.3 with no \
         resonance. Harmonics 2 to 8 sit within about 4 dB \
         of the recording. Notes swell in over about 0.6 to 1 s and hold; vibrato at about 4.4 Hz \
         swinging about 70 cents peak to peak, as on the recording (depth set per panel, since each \
         panel's depth pot has its own dead zone). Play single held notes around G#4 to A5 and add a big \
         reverb after the synth.",
        &p,
    )
}

/// Console-style presets: each is a JSON source in `src/console/` with its words, its measured
/// patch and its gesture. Its tags are "console", the kind of machine and the wave it plays, and
/// its name is the gesture's too. Each was fitted on the synth against a render of a console's
/// sound chip built from its documented spec, so the stored values are the measured ones, except
/// FINE: each stores its intended pitch, and a unit profile adds the unit's correction at load.
/// `console/before_tuning_migration.json` keeps the patches as they shipped before that, with this
/// unit's correction in FINE.
const CONSOLE_SOURCES: [(&str, &str); 15] = [
    ("10_Thin_Pulse_Lead.ps3300.json", include_str!("console/thin_pulse_lead.json")),
    ("11_Quarter_Pulse_Lead.ps3300.json", include_str!("console/quarter_pulse_lead.json")),
    ("12_Hollow_Square_Lead.ps3300.json", include_str!("console/hollow_square_lead.json")),
    ("13_Rising_Pulse_Sweep_Trajectory.json", include_str!("console/rising_pulse_sweep.json")),
    ("14_Two_Note_Pickup_Blip_Trajectory.json", include_str!("console/two_note_pickup_blip.json")),
    ("15_Fast_Minor_Arpeggio_Trajectory.json", include_str!("console/fast_minor_arpeggio.json")),
    ("16_Wavering_Square_Lead.ps3300.json", include_str!("console/wavering_square_lead.json")),
    ("17_Soft_Wavering_Lead.ps3300.json", include_str!("console/soft_wavering_lead.json")),
    ("18_Two_Step_Menu_Blip_Trajectory.json", include_str!("console/two_step_menu_blip.json")),
    ("19_Decaying_Square_Lead.ps3300.json", include_str!("console/decaying_square_lead.json")),
    ("20_Plucked_Pulse_Harp.ps3300.json", include_str!("console/plucked_pulse_harp.json")),
    ("21_Soft_String_Pad.ps3300.json", include_str!("console/soft_string_pad.json")),
    ("22_Soft_Arcade_Voice.ps3300.json", include_str!("console/soft_arcade_voice.json")),
    ("23_Arcade_Siren_Sweep.ps3300.json", include_str!("console/arcade_siren_sweep.json")),
    ("24_Fast_Down_Up_Sweep_Trajectory.json", include_str!("console/fast_down_up_sweep.json")),
];

const GATE_PAD: (&str, &str) = ("62_Trance_Sixteenth_Gate_Pad_Trajectory.json", include_str!("genre/trance_sixteenth_gate_pad.json"));

/// Genre presets, one JSON source each in `src/genre/`, in family order: acid,
/// house and techno, funk and disco, vaporwave, leads and strings, avant-garde,
/// then ambient, bass and beats, Berlin and space, keys and texture.
/// Each was fitted on the synth against a render of a written target or of a
/// circuit or voice model, never a recording of the original, and each
/// description says which render it was.
const GENRE_SOURCES: [(&str, &str); 43] = [
    ("25_Acid_Squelch_Sawtooth_Bass.ps3300.json", include_str!("genre/acid_squelch_sawtooth_bass.json")),
    ("26_Acid_Squelch_Rectangle_Bass.ps3300.json", include_str!("genre/acid_squelch_rectangle_bass.json")),
    ("27_Rubber_Acid_Boing_Bass.ps3300.json", include_str!("genre/rubber_acid_boing_bass.json")),
    ("28_Acid_Sixteenths_Slides_Accents_Trajectory.json", include_str!("genre/acid_sixteenths_slides_accents.json")),
    ("29_Warehouse_Minor_Ninth_Stab.ps3300.json", include_str!("genre/warehouse_minor_ninth_stab.json")),
    ("30_Detuned_Sawtooth_Bass.ps3300.json", include_str!("genre/detuned_sawtooth_bass.json")),
    ("31_Techno_String_Ensemble.ps3300.json", include_str!("genre/techno_string_ensemble.json")),
    ("32_Dub_Techno_Resonant_Chord.ps3300.json", include_str!("genre/dub_techno_resonant_chord.json")),
    ("33_Hardcore_Organ_Hit.ps3300.json", include_str!("genre/hardcore_organ_hit.json")),
    ("34_Three_Oscillator_Funk_Bass.ps3300.json", include_str!("genre/three_oscillator_funk_bass.json")),
    ("35_Narrow_Pulse_Funk_Keys.ps3300.json", include_str!("genre/narrow_pulse_funk_keys.json")),
    ("36_Talkbox_Wow_Resonator_Trajectory.json", include_str!("genre/talkbox_wow_resonator.json")),
    ("37_Munich_Octave_Disco_Sequence_Trajectory.json", include_str!("genre/munich_octave_disco_sequence.json")),
    ("38_Cassette_Wow_Vapor_Ensemble.ps3300.json", include_str!("genre/cassette_wow_ensemble.json")),
    ("39_Mall_Atrium_Bell_Keys.ps3300.json", include_str!("genre/mall_atrium_bell_keys.json")),
    ("40_Slowed_Haze_Vibrato_Line.ps3300.json", include_str!("genre/slowed_haze_vibrato_line.json")),
    ("41_Prog_Ladder_Glide_Solo_Trajectory.json", include_str!("genre/prog_ladder_glide_solo.json")),
    ("42_Bright_Horn_Section.ps3300.json", include_str!("genre/bright_horn_section.json")),
    ("43_Phased_String_Wash.ps3300.json", include_str!("genre/phased_string_wash.json")),
    ("44_Pure_Vibrato_Whistle.ps3300.json", include_str!("genre/pure_vibrato_whistle.json")),
    ("45_Chirping_Songbird.ps3300.json", include_str!("genre/chirping_songbird.json")),
    ("46_Baroque_Ladder_Harpsichord.ps3300.json", include_str!("genre/baroque_ladder_harpsichord.json")),
    ("47_Harmonic_Series_Chord_Trajectory.json", include_str!("genre/harmonic_series_chord.json")),
    ("48_Non_Octave_Scale_Solo_Trajectory.json", include_str!("genre/non_octave_scale_solo.json")),
    ("49_Glissando_Cloud_Trajectory.json", include_str!("genre/glissando_cloud.json")),
    ("50_Random_Resonator_Burble_Trajectory.json", include_str!("genre/random_resonator_burble.json")),
    ("51_Slow_Drift_Swell.ps3300.json", include_str!("genre/slow_drift_swell.json")),
    ("52_Creeping_Partial_Drone_Trajectory.json", include_str!("genre/creeping_partial_drone.json")),
    ("53_New_Age_Crystal_Chime.ps3300.json", include_str!("genre/new_age_crystal_chime.json")),
    ("54_Bouncing_Ball_Ping_Trajectory.json", include_str!("genre/bouncing_ball_ping.json")),
    ("55_Trap_Boom_Drop_Bass.ps3300.json", include_str!("genre/trap_boom_drop_bass.json")),
    ("56_Dubstep_Wobble_Rate_Shifts_Trajectory.json", include_str!("genre/dubstep_wobble_rate_shifts.json")),
    ("57_G_Funk_Gliding_Whine_Line_Trajectory.json", include_str!("genre/g_funk_gliding_whine_line.json")),
    ("58_Pumping_Octave_Bass_Trajectory.json", include_str!("genre/pumping_octave_bass.json")),
    ("59_Berlin_Opening_Filter_Ostinato_Trajectory.json", include_str!("genre/berlin_opening_filter_ostinato.json")),
    ("60_Robot_Vowel_Monotone_Phrase_Trajectory.json", include_str!("genre/robot_vowel_monotone_phrase.json")),
    ("61_Circuit_Bubbles_Trajectory.json", include_str!("genre/circuit_bubbles.json")),
    GATE_PAD,
    ("63_Lofi_Dusty_Tine_Wobble.ps3300.json", include_str!("genre/lofi_dusty_tine_wobble.json")),
    ("64_Triphase_String_Machine.ps3300.json", include_str!("genre/triphase_string_machine.json")),
    ("65_Synthpop_Breathing_Width_Melody.ps3300.json", include_str!("genre/synthpop_breathing_width_melody.json")),
    ("66_Pinging_Drop_Tom_Kit.ps3300.json", include_str!("genre/pinging_drop_tom_kit.json")),
    ("67_Pinging_Drop_Tom_Fill_Trajectory.json", include_str!("genre/pinging_drop_tom_fill.json")),
];

/// Presets matched to recordings of other makers' synths, one JSON source each in `src/matched/`.
/// The recordings are not in this repository; each description gives the score against its own.
/// They store their intended pitch, as the console set does. No file is numbered 72 to 78.
const MATCHED_SOURCES: [(&str, &str); 7] = [
    ("68_Slow_Beating_Drone.ps3300.json", include_str!("matched/slow_beating_drone.json")),
    ("69_Breathing_Width_Bass.ps3300.json", include_str!("matched/breathing_width_bass.json")),
    ("70_Night_Stab_Pad.ps3300.json", include_str!("matched/night_stab_pad.json")),
    ("71_Short_Round_Bass.ps3300.json", include_str!("matched/short_round_bass.json")),
    ("79_Dry_Plucked_Bass.ps3300.json", include_str!("matched/dry_plucked_bass.json")),
    ("80_Glass_Slow_Pad.ps3300.json", include_str!("matched/glass_slow_pad.json")),
    ("81_Soft_Poly_Keys.ps3300.json", include_str!("matched/soft_poly_keys.json")),
];

/// One JSON preset source, as stored in `src/console/`, `src/genre/` and `src/matched/`.
#[derive(serde::Deserialize)]
struct Source {
    file: String,
    name: String,
    /// The genre and matched sources name their own category; the console set derives it.
    #[serde(default)]
    category: Option<String>,
    /// Console: "console", the kind of machine ("8-bit", "handheld", "arcade") and the
    /// waveform. Genre: the genre first, then role and style.
    #[serde(default)]
    tags: Vec<String>,
    description: String,
    patch: PartialSemanticPatch,
    #[serde(default)]
    trajectory: Option<TrajectorySpec>,
    #[serde(default)]
    note_swoop: Option<NoteSwoop>,
    /// The console set stores its intended pitch; see `crate::profile`.
    #[serde(default)]
    tuning: Option<PresetTuning>,
}

fn from_sources(sources: &[(&'static str, &str)], category: impl Fn(&Source) -> String) -> Vec<(&'static str, PresetFile)> {
    sources
        .iter()
        .map(|&(file, text)| {
            let src: Source = serde_json::from_str(text).unwrap_or_else(|e| panic!("{file}: preset source does not parse: {e}"));
            debug_assert_eq!(src.file, file, "file name in the source matches the table");
            let tags: Vec<&str> = src.tags.iter().map(String::as_str).collect();
            let mut f = preset(&src.name, &category(&src), &tags, &src.description, &src.patch);
            f.trajectory = src.trajectory;
            f.note_swoop = src.note_swoop;
            f.tuning = src.tuning;
            (file, f)
        })
        .collect()
}

/// The console-style presets with their bundled file names.
pub fn console_presets() -> Vec<(&'static str, PresetFile)> {
    from_sources(&CONSOLE_SOURCES, |src| if src.trajectory.is_some() { "Trajectory" } else { "Console" }.to_string())
}

/// The genre presets with their bundled file names, each in the category its
/// source names.
pub fn genre_presets() -> Vec<(&'static str, PresetFile)> {
    from_sources(&GENRE_SOURCES, |src| src.category.clone().unwrap_or_default())
}

/// The presets matched to recordings, with their bundled file names.
pub fn matched_presets() -> Vec<(&'static str, PresetFile)> {
    from_sources(&MATCHED_SOURCES, |src| src.category.clone().unwrap_or_default())
}

/// Factory starting patches with periodic amplitude modulation. The silent
/// guide compares these frequently, independent of the user's preset folder.
pub fn pulse_examples() -> &'static [(&'static str, PresetFile)] {
    static EXAMPLES: std::sync::OnceLock<Vec<(&str, PresetFile)>> = std::sync::OnceLock::new();
    EXAMPLES.get_or_init(|| from_sources(&[GATE_PAD], |src| src.category.clone().unwrap_or_default()))
}

pub fn factory_presets() -> Vec<(&'static str, PresetFile)> {
    let mut all = classic_presets();
    all.extend(console_presets());
    all.extend(genre_presets());
    all.extend(matched_presets());
    all
}

/// The factory set as library rows, in file order.
pub fn factory_summaries() -> Vec<PresetSummary> {
    factory_presets().iter().map(|(file, f)| PresetSummary::of(file, f)).collect()
}

/// A factory preset by query, with the library's rules: file name, then full
/// name, then a unique part of either; an ambiguous query lists every match.
pub fn find(query: &str) -> Result<PresetFile, LibraryError> {
    let mut all = factory_presets();
    let entries: Vec<Candidate> = all.iter().map(|(file, f)| PresetSummary::of(file, f).candidate()).collect();
    let i = resolve(query, &entries)?;
    Ok(all.swap_remove(i).1)
}

fn classic_presets() -> Vec<(&'static str, PresetFile)> {
    vec![
        (PURE_SINE_FILE, pure_filtered_sine()),
        (JUMP_BRASS_FILE, fading_poly_brass()),
        (UFO_HOVER_FILE, classic_ufo_hover()),
        (FORMANT_CHOIR_FILE, slow_vowel_choir()),
        (CLUSTER_TO_CHORD_FILE, cluster_to_chord()),
        (TRANCE_LEAD_FILE, trance_lead()),
        (RAVE_SWOOP_FILE, rave_swoop()),
        (PULSE_SEQUENCE_FILE, brightening_pulse_sequence()),
        (MELLOW_BRASS_FILE, mellow_swell_brass()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::SafetyLimiter;
    use crate::semantic::SemanticPatch;

    fn presets_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets")
    }

    /// A library of the factory's files alone: each file of presets/ that begins with two digits and an
    /// underscore, copied to a folder of the test's own. A sound the person saved stands in presets/ too,
    /// under a name of its own, and no query here may meet it.
    struct Bundled {
        lib: crate::preset::PresetLibrary,
        dir: std::path::PathBuf,
    }

    impl Bundled {
        fn copy() -> Self {
            let dir = crate::test_dir::fresh("bundled-presets");
            std::fs::create_dir_all(&dir).unwrap();
            for entry in std::fs::read_dir(presets_dir()).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_file() && matches!(name.as_bytes(), [a, b, b'_', ..] if a.is_ascii_digit() && b.is_ascii_digit()) {
                    std::fs::copy(&path, dir.join(&name)).unwrap();
                }
            }
            Self { lib: crate::preset::PresetLibrary::new(&dir), dir }
        }
    }

    impl Drop for Bundled {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn bundled_files_match_the_code() {
        for (file, expected) in factory_presets() {
            let path = presets_dir().join(file);
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}; run `cargo run -p ps3300-core --example export_factory`", path.display()));
            let parsed: PresetFile = serde_json::from_str(&text).unwrap();
            assert_eq!(parsed, expected, "{file} is stale; rerun the export example");
        }
    }

    /// Every factory preset has its row, no other file carries a factory number, and each query finds
    /// one sound. A sound of the person's own saved in presets/ is no fault: read with the folder whole,
    /// a saved "My Choir" failed it on "choir". Seen failing so, and with one of the factory's files
    /// left out of the listing.
    #[test]
    fn library_lists_and_finds_the_bundled_set() {
        let bundled = Bundled::copy();
        let lib = &bundled.lib;
        let listed = lib.list();
        assert_eq!(listed.len(), factory_presets().len(), "a file with a factory number is not in the code, or one is missing: {listed:?}");
        for (file, preset) in factory_presets() {
            let row = listed.iter().find(|p| p.file == file).unwrap_or_else(|| panic!("{file} is not listed: {listed:?}"));
            assert_eq!((row.has_trajectory, &row.error), (preset.trajectory.is_some(), &None), "{file}");
        }
        for query in [
            "sine", "fading", "ufo", "choir", "cluster to chord", "trance lead", "rave swoop", "brightening", "mellow swell",
            "quarter pulse", "soft wavering", "decaying square", "soft string pad", "arcade voice", "siren", "down-up",
            "acid squelch sawtooth", "detuned sawtooth", "funk keys", "cassette", "horn section", "songbird", "glissando",
            "creeping partial", "crystal chime", "bouncing ball", "trap boom", "dubstep", "g-funk", "pumping octave", "berlin",
            "robot vowel", "circuit bubbles", "trance sixteenth", "lofi", "triphase", "synthpop", "drop tom kit", "drop tom fill",
            "beating drone", "width bass", "night stab", "round bass", "soft poly keys",
        ] {
            assert!(lib.load(query).is_ok(), "{query}");
        }
    }

    /// A preset is called by what it sounds like: no name, tag, description, gesture name or file
    /// name borrows the name of an artist, a band, a record, a film, a game, a maker or a product.
    #[test]
    fn no_preset_borrows_a_name() {
        const BORROWED: &[&str] = &[
            // Artists, bands, records.
            "van halen", "1984", "vangelis", "darude", "sandstorm", "mentasm", "tomita", "carlos", "switched on", "bach",
            "grisey", "xenakis", "subotnick", "eno", "airport", "airports", "radigue", "ciani", "jarre", "oxygene", "moroder",
            "worrell", "parliament", "mothership", "troutman", "zapp", "emerson", "barron", "barrons", "kraftwerk",
            "tangerine", "reese", "saunderson", "dre",
            // Films, shows, games.
            "thx", "deep note", "blade runner", "stranger", "outrun", "forbidden planet", "star wars", "r2", "r2d2",
            "mega man", "metroid", "mario", "zelda", "final fantasy", "pokemon", "phantasy star", "pac man",
            // Makers, machines and their chips.
            "oberheim", "ob xa", "two voice", "roland", "juno", "jupiter", "jp8", "jp 8", "yamaha", "cs 80", "dx7", "casio",
            "cz", "korg m1", "moog", "minimoog", "arp 2500", "arp", "buchla", "eminent", "solina", "clavinet", "hohner",
            "simmons", "hoover", "303", "tb", "808", "tr", "nes", "2a03", "famicom", "nintendo", "game boy", "dmg", "snes",
            "s dsp", "sega", "master system", "sms", "sn76489", "namco", "wsg", "syntorial",
        ];
        let words = |s: &str| {
            let spaced: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
            format!(" {} ", spaced.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        let mut found = Vec::new();
        for (file, p) in factory_presets() {
            let gesture = p.trajectory.as_ref().map(|t| t.name.as_str()).unwrap_or_default();
            let read = [file, &p.name, &p.tags.join(" "), &p.description, gesture].map(words);
            for word in BORROWED {
                if read.iter().any(|text| text.contains(&format!(" {word} "))) {
                    found.push(format!("{file}: {word}"));
                }
            }
        }
        // The console sources whole, and the patches they shipped with, which no preset shows.
        let before = ("before_tuning_migration.json", include_str!("console/before_tuning_migration.json"));
        for (file, text) in CONSOLE_SOURCES.into_iter().chain([before]) {
            let text = words(text);
            found.extend(BORROWED.iter().filter(|w| text.contains(&format!(" {w} "))).map(|w| format!("source of {file}: {w}")));
        }
        assert!(found.is_empty(), "{found:#?}");
    }

    /// No two presets share a name (ignoring case and punctuation, as queries
    /// do) or a file stem, and each one loads by a query of its own name, from
    /// the factory set and from the bundled directory. A new preset whose name
    /// is a part of another's still passes: the exact name wins.
    #[test]
    fn every_preset_name_is_unique_and_reaches_itself() {
        let all = factory_presets();
        let mut names = std::collections::HashSet::new();
        let mut stems = std::collections::HashSet::new();
        for (file, p) in &all {
            assert!(!p.name.trim().is_empty(), "{file} has no name");
            assert!(names.insert(norm(&p.name)), "two presets are named {:?}", p.name);
            assert!(stems.insert(norm(file.trim_end_matches(".json").trim_end_matches(".ps3300"))), "two files are {file}");
        }
        let bundled = Bundled::copy();
        let lib = &bundled.lib;
        for (file, p) in &all {
            let found = find(&p.name).unwrap_or_else(|e| panic!("factory query {:?}: {e}", p.name));
            assert_eq!(found.name, p.name);
            let path = lib.find(&p.name).unwrap_or_else(|e| panic!("library query {:?}: {e}", p.name));
            assert_eq!(path.file_name().unwrap().to_string_lossy(), *file);
            assert_eq!(find(file).unwrap().name, p.name, "by file name");
        }
    }

    /// "brass" is two presets; the load reports both instead of picking one.
    #[test]
    fn an_ambiguous_factory_query_lists_its_candidates() {
        match find("brass") {
            Err(LibraryError::Ambiguous { candidates, .. }) => {
                let names: Vec<&str> = candidates.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(names, ["Fading Poly Brass", "Mellow Swell Brass"]);
            }
            other => panic!("expected ambiguity, got {:?}", other.map(|f| f.name)),
        }
        let bundled = Bundled::copy();
        let lib = &bundled.lib;
        assert!(matches!(lib.load("brass"), Err(LibraryError::Ambiguous { .. })));
        assert!(matches!(lib.load("lead"), Err(LibraryError::Ambiguous { .. })));
        assert_eq!(find("fading").unwrap().name, "Fading Poly Brass");
        let empty = crate::preset::PresetLibrary::new(std::env::temp_dir().join(format!("ps3300-no-lib-{}", std::process::id())));
        assert_eq!(empty.load_or_factory("mellow").unwrap().name, "Mellow Swell Brass", "factory fallback");
        assert!(matches!(empty.load_or_factory("brass"), Err(LibraryError::Ambiguous { .. })));
    }

    /// Every preset has a category and tags; every console preset is tagged
    /// "console", its kind of machine and the wave it plays.
    #[test]
    fn presets_carry_categories_and_tags() {
        let machines = [("8-bit", ["pulse", "square"]), ("handheld", ["square", "wavetable"]), ("handheld", ["pulse", "square"]), ("16-bit", ["sampled"; 2]), ("arcade", ["wavetable"; 2])];
        for (file, p) in factory_presets() {
            assert!(!p.category.is_empty(), "{file}");
            assert!(!p.tags.is_empty(), "{file}");
            assert!(p.tags.iter().all(|t| !t.is_empty() && *t == t.to_lowercase() && !t.contains(' ')), "{file}: tags are lowercase-kebab");
        }
        for (file, p) in console_presets() {
            assert_eq!(p.tags.first().map(String::as_str), Some("console"), "{file}");
            assert!(machines.iter().any(|(kind, waves)| p.tags[1] == *kind && waves.contains(&p.tags[2].as_str())), "{file}: {:?}", p.tags);
        }
        // One spelling per category, so the picker never shows "Lead" and "Leads" as two groups.
        let groups: Vec<String> = crate::preset::group_by_category(&factory_summaries()).into_iter().map(|(c, _)| c).collect();
        let mut seen = std::collections::HashSet::new();
        for c in &groups {
            let key: String = c.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
            assert!(seen.insert(key.trim_end_matches('s').to_string()), "category {c:?} has a near twin in {groups:?}");
        }
        assert!(groups.starts_with(&["Fundamentals".to_string(), "Brass".into(), "FX".into()]), "{groups:?}");
    }

    /// The console set: fifteen presets, the measured duty choices kept, and
    /// every one says its reference was a chip-spec render.
    #[test]
    fn console_presets_keep_their_measured_choices() {
        let set = console_presets();
        assert_eq!(set.len(), 15);
        for (file, p) in &set {
            assert!(p.description.contains("documented spec"), "{file} names its reference");
            assert!(!p.description.contains(['\u{2013}', '\u{2014}']), "{file} has a dash");
            assert_eq!(p.trajectory.is_some(), file.ends_with("_Trajectory.json"), "{file}");
            // The file is named by the preset's name, and the gesture by the same name.
            assert_eq!(norm(&file[3..]), norm(&p.name) + if p.trajectory.is_some() { "trajectoryjson" } else { "ps3300json" });
            assert_eq!(p.trajectory.as_ref().map_or(&p.name, |t| &t.name), &p.name, "{file}");
        }
        let find = |name: &str| set.iter().find(|(_, p)| p.name == name).map(|(_, p)| p.patch.panels[2]).unwrap();
        assert_eq!(find("Quarter Pulse Lead").sg_waveform, SgWaveform::Rectangle2, "REC 2 measured as 25% duty");
        assert_eq!(find("Hollow Square Lead").sg_waveform, SgWaveform::Rectangle1, "REC 1 is the 50% square");
    }

    /// A name as queries compare it: letters and digits, lower case.
    fn norm(s: &str) -> String {
        s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase()
    }

    /// The console patches as they shipped before the tuning migration, by the number their file
    /// name starts with, which a rename keeps.
    fn before_migration() -> std::collections::BTreeMap<String, PartialSemanticPatch> {
        let v: serde_json::Value = serde_json::from_str(include_str!("console/before_tuning_migration.json")).unwrap();
        let by_file: std::collections::BTreeMap<String, PartialSemanticPatch> = serde_json::from_value(v["patches"].clone()).unwrap();
        by_file.into_iter().map(|(file, patch)| (file[..2].to_string(), patch)).collect()
    }

    /// FINE a partial patch gives panel `i`, as written in the source.
    fn raw_fine(p: &PartialSemanticPatch, i: usize) -> f32 {
        p.panel(i).and_then(|x| x.fine_cents).or(p.all_panels.as_ref().and_then(|a| a.fine_cents)).unwrap_or(0.0)
    }

    /// Each migrated console source's patch as written, by file name.
    fn migrated_sources() -> std::collections::BTreeMap<String, PartialSemanticPatch> {
        CONSOLE_SOURCES.iter().map(|(file, text)| (file.to_string(), serde_json::from_str::<Source>(text).unwrap().patch)).collect()
    }

    fn panels_on(p: &SemanticPatch) -> Vec<usize> {
        (0..3).filter(|&i| p.mixer.channel_on(i) && p.mixer.channel_volume(i) > 0.0).collect()
    }

    fn correction(fine: f32, pots: [f32; 12]) -> Option<crate::profile::PanelCorrection> {
        Some(crate::profile::PanelCorrection {
            correction: crate::scala::TuningCorrection { fine_cents: fine, pot_cents: pots, ..Default::default() },
            age_s: 0,
            source: crate::profile::CorrectionSource::Profile,
            minutes_since_power_on: None,
        })
    }

    /// Presets 10 to 24 store their intended pitch. The FINE they shipped with, less the intended
    /// FINE, is the correction each was fitted with, and each description states it. Loaded with
    /// that correction as the unit profile, the migrated preset sends every CC the old file sent,
    /// within one 7-bit step: the migration changed FINE and nothing else.
    #[test]
    fn a_migrated_console_preset_with_its_fit_day_correction_sends_the_old_ccs() {
        let old = before_migration();
        let src = migrated_sources();
        assert_eq!(old.len(), 15);
        for (file, p) in console_presets() {
            assert_eq!(p.tuning, Some(PresetTuning { stored_as: crate::profile::PitchStorage::Intended }), "{file}");
            let was = &old[&file[..2]];
            let fit_day: [f32; 3] = std::array::from_fn(|i| raw_fine(was, i) - raw_fine(&src[file], i));
            let on = panels_on(&p.patch);
            let stated: Vec<String> = on.iter().map(|&i| raw_fine(was, i)).map(|c| if c == 0.0 { "0".into() } else { format!("+{c}") }).collect();
            if on.len() == 1 {
                assert!(p.description.contains(&format!("fitted at FINE {}", stated[0])), "{file}: {stated:?} not in {}", p.description);
            } else {
                assert!(p.description.contains(&format!("fitted at {}", stated.join(" / "))), "{file}: {stated:?}");
            }
            let (tuned, report) = crate::profile::tune_for_unit(&p, &fit_day.map(|c| correction(c, [0.0; 12])));
            assert!(report.calibrated && report.clamped.is_empty(), "{file}: {report:?}");
            let sent = tuned.to_hardware();
            let shipped = SemanticPatch::default().applied(was).quantized().to_hardware(Default::default());
            let rows = sent.panels.iter().chain([&sent.mixer]).zip(shipped.panels.iter().chain([&shipped.mixer]));
            for (row, (a, b)) in rows.enumerate() {
                for cc in 0..128 {
                    assert!(a[cc].abs_diff(b[cc]) <= 1, "{file}: row {row} CC {cc} sends {} where the old file sent {}", a[cc], b[cc]);
                }
            }
        }
    }

    /// The 2026-12-09 calibration: cents off per key on each panel, measured at FINE 0 and every
    /// pot 0, and the correction calibrate_tuning proposed.
    fn calibration_2026_12_09() -> ([Option<crate::profile::PanelCorrection>; 3], [[Option<f32>; 12]; 3]) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/calibration/2026-12-09-before.json");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let t = crate::profile::tunings_from_calibration(&v);
        let errors = std::array::from_fn(|i| t[i].as_ref().unwrap().error_cents);
        (t.map(|t| t.and_then(|t| correction(t.fine_cents, t.pot_cents))), errors)
    }

    /// What a migrated preset loaded with the 2026-12-09 calibration sends, read through the
    /// additive model the calibration rests on: a key sounds its measured error plus FINE plus its
    /// pot, one to one. Under that model every key of every sounding panel lands within one 7-bit
    /// step of the stored pitch, so the load routes each panel's and each key's correction to the
    /// right CC without clamping, and the CC grid costs under a step. Without the correction the
    /// same keys sound the drift, up to 21 cents flat. The proposal is minus the measured error, so
    /// this cannot show the unit obeys the model; `the_additive_model_predicts_the_2026_12_09_read_back`
    /// checks that against the hardware.
    #[test]
    fn with_the_2026_12_09_calibration_each_key_sounds_the_stored_pitch() {
        let (corrections, errors) = calibration_2026_12_09();
        let step = 100.0 / 63.0;
        let mut worst = 0.0f32;
        for (file, p) in console_presets() {
            let (tuned, report) = crate::profile::tune_for_unit(&p, &corrections);
            assert!(report.calibrated && report.applied.len() == 3, "{file}");
            let sent = SemanticPatch::from_hardware(&tuned.to_hardware());
            for i in panels_on(&p.patch) {
                let want = p.patch.panels[i].fine_cents;
                for (k, err) in errors[i].iter().enumerate() {
                    let Some(err) = err else { continue };
                    let heard = err + sent.panels[i].fine_cents + sent.panels[i].temperament_cents[k];
                    worst = worst.max((heard - want).abs());
                    assert!((heard - want).abs() <= step, "{file} panel {} key {k}: {heard} cents against {want}", i + 1);
                }
            }
        }
        assert!(worst > 0.5, "the CC grid shows: {worst}");
    }

    /// The model above against the unit. On 2026-12-09 calibrate_tuning measured every key at FINE
    /// 0 and every pot 0 (`2026-12-09-before.json`), wrote a correction, and measured again with
    /// the FINE and pots it had written (`2026-12-09-after.json`, `current` per panel). Measured
    /// error plus FINE plus pot predicts the second reading within 5 cents on every key. Most of the
    /// miss is one offset per panel (LEFT read 2.3 cents sharper than predicted: drift between the
    /// passes or FINE not sounding exactly as sent, which these readings cannot separate); the
    /// key-to-key shape, which the pots set, matches within 2.5 cents. The pots were within 10 cents of 0, where the readings cannot tell the
    /// measured pot law (`curves::TEMPERAMENT_POT`) from one to one.
    #[test]
    fn the_additive_model_predicts_the_2026_12_09_read_back() {
        let file = |name: &str| -> serde_json::Value {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/calibration").join(name);
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let (before, after) = (file("2026-12-09-before.json"), file("2026-12-09-after.json"));
        let f = |v: &serde_json::Value| v.as_f64().unwrap();
        for (b, a) in before["panels"].as_array().unwrap().iter().zip(after["panels"].as_array().unwrap()) {
            let name = b["name"].as_str().unwrap();
            assert_eq!(name, a["name"].as_str().unwrap());
            let fine = f(&a["current"]["fine_cents"]);
            let miss: Vec<f64> = (0..12)
                .map(|k| {
                    let predicted = f(&b["proposal"]["error_cents"][k]) + fine + f(&a["current"]["temperament_cents"][k]);
                    predicted - f(&a["proposal"]["error_cents"][k])
                })
                .collect();
            let offset = miss.iter().sum::<f64>() / 12.0;
            for (k, m) in miss.iter().enumerate() {
                assert!(m.abs() <= 5.0, "{name} key {k}: predicted {m:.2} cents off the read-back");
                assert!((m - offset).abs() <= 2.5, "{name} key {k}: shape off by {:.2} cents", m - offset);
            }
        }
    }

    /// The comparison with the old files under the 2026-12-09 calibration. The old FINE values
    /// were set on the days each preset was fitted, when the panels sat 10 to 25 cents flat, so
    /// only the presets whose fit-day FINE was within a step of the 2026-12-09 proposal (+12.0 /
    /// +9.8 / +10.8) send the same FINE CC; the others differ by the drift between the two days.
    /// No preset sends the old pots: the profile adds a per-key correction the old files never had.
    #[test]
    fn against_the_old_files_under_the_2026_12_09_calibration() {
        let (corrections, _) = calibration_2026_12_09();
        let old = before_migration();
        let mut same_fine = Vec::new();
        for (file, p) in console_presets() {
            let (tuned, _) = crate::profile::tune_for_unit(&p, &corrections);
            let new = tuned.to_hardware();
            let was = SemanticPatch::default().applied(&old[&file[..2]]).quantized().to_hardware(Default::default());
            let on = panels_on(&p.patch);
            let fine_cc = crate::semantic::PANEL_FIELDS.iter().find(|f| f.name == "fine_cents").unwrap().cc[0] as usize;
            if on.iter().all(|&i| new.panels[i][fine_cc].abs_diff(was.panels[i][fine_cc]) <= 1) {
                same_fine.push(&file[..2]);
            }
            let pots = crate::semantic::PANEL_FIELDS.iter().find(|f| f.name == "temperament_cents").unwrap().cc;
            let most = on.iter().flat_map(|&i| pots.iter().map(move |&c| (i, c as usize))).map(|(i, c)| new.panels[i][c].abs_diff(was.panels[i][c])).max();
            assert!(most >= Some(2), "{file}: pots {most:?}");
        }
        assert_eq!(same_fine, ["10", "20", "22", "23", "24"]);
    }

    /// The genre set: every preset has a category, lowercase-kebab tags with
    /// the genre first, a description with no dashes that says its reference
    /// was a render and not a recording, and a trajectory exactly when its
    /// file name says so.
    #[test]
    fn genre_presets_name_their_category_genre_and_reference() {
        // 70s and 80s are eras, not genres: the string machine and the synth
        // toms belong to a decade's sound across many genres, so the decade
        // leads their tags.
        const GENRES: [&str; 24] = [
            "acid", "techno", "detroit-techno", "dub-techno", "deep-house", "rave", "funk", "disco", "vaporwave",
            "baroque", "synth-pop", "electronic", "prog-rock", "ambient", "avant-garde", "trap", "dubstep", "g-funk",
            "synthwave", "berlin-school", "trance", "lofi-hip-hop", "70s", "80s",
        ];
        let set = genre_presets();
        assert_eq!(set.len(), 43);
        for (file, p) in &set {
            assert!(!p.category.trim().is_empty(), "{file} has no category");
            assert_eq!(p.category == "Trajectory", p.trajectory.is_some(), "{file}: category {:?}", p.category);
            assert!(!p.tags.is_empty(), "{file} has no tags");
            let kebab = |t: &str| !t.is_empty() && t.split('-').all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
            assert!(p.tags.iter().all(|t| kebab(t)), "{file}: tags {:?} are not lowercase-kebab", p.tags);
            assert!(GENRES.contains(&p.tags[0].as_str()), "{file}: first tag {:?} is not a genre", p.tags[0]);
            assert!(!p.description.contains(['\u{2013}', '\u{2014}']) && !p.description.contains(" - "), "{file} has a dash");
            assert!(
                p.description.contains("Fitted on the synth against a render of") && p.description.contains("not a recording"),
                "{file} does not name its reference"
            );
            assert_eq!(p.trajectory.is_some(), file.ends_with("_Trajectory.json"), "{file}");
        }
        let swoop = set.iter().find(|(_, p)| p.name == "Rubber Acid Boing Bass").and_then(|(_, p)| p.note_swoop).expect("swoop kept");
        assert_eq!((swoop.semitones, swoop.time_ms), (2.5, 90), "fitted swoop read from the source");
        let scoop = set.iter().find(|(_, p)| p.name == "Bright Horn Section").and_then(|(_, p)| p.note_swoop).expect("the scoop the fit was taken with");
        assert_eq!((scoop.semitones, scoop.time_ms), (-0.25, 150));
    }

    /// The matched set: each is tagged a recreation, stores its intended pitch, names no dash, and
    /// says it was fitted against a recording that is not kept here, with its score in dB.
    #[test]
    fn matched_presets_say_they_follow_a_recording() {
        let set = matched_presets();
        assert_eq!(set.len(), 7);
        for (file, p) in &set {
            assert!(p.trajectory.is_none(), "{file}");
            assert!(["Bass", "Pad", "Keys"].contains(&p.category.as_str()), "{file}: category {:?}", p.category);
            assert_eq!(p.tags[0], "recreation", "{file}");
            assert_eq!(p.tuning, Some(PresetTuning { stored_as: crate::profile::PitchStorage::Intended }), "{file}");
            assert!(!p.description.contains(['\u{2013}', '\u{2014}']) && !p.description.contains(" - "), "{file} has a dash");
            for said in ["Fitted on the synth against a recording of", "not kept here", "dB of the recording"] {
                assert!(p.description.contains(said), "{file} does not say {said:?}");
            }
        }
    }

    /// Every key a preset source sets is read: the patch types ignore unknown
    /// fields, so a misspelled one would otherwise vanish without an error.
    /// The console set derives its category, so a console source that names
    /// one fails here too.
    #[test]
    fn every_source_field_is_read() {
        fn paths(v: &serde_json::Value, at: String, out: &mut std::collections::BTreeSet<String>) {
            match v {
                serde_json::Value::Object(m) => {
                    for (k, x) in m.iter().filter(|(_, x)| !x.is_null()) {
                        paths(x, format!("{at}.{k}"), out);
                    }
                }
                serde_json::Value::Array(a) => {
                    for (i, x) in a.iter().enumerate() {
                        paths(x, format!("{at}[{i}]"), out);
                    }
                }
                _ => {
                    out.insert(at);
                }
            }
        }
        let top = ["file", "name", "tags", "description", "patch", "trajectory", "note_swoop", "tuning"];
        let console = CONSOLE_SOURCES.iter().map(|s| (s, false));
        for ((file, text), reads_category) in console.chain(GENRE_SOURCES.iter().chain(&MATCHED_SOURCES).map(|s| (s, true))) {
            let raw: serde_json::Value = serde_json::from_str(text).unwrap();
            for key in raw.as_object().unwrap().keys() {
                let read = top.contains(&key.as_str()) || (reads_category && key == "category");
                assert!(read, "{file}: key {key:?} is not read");
            }
            let src: Source = serde_json::from_str(text).unwrap();
            let read = [
                ("patch", serde_json::to_value(&src.patch).unwrap()),
                ("trajectory", serde_json::to_value(&src.trajectory).unwrap()),
                ("note_swoop", serde_json::to_value(src.note_swoop).unwrap()),
                ("tuning", serde_json::to_value(src.tuning).unwrap()),
            ];
            for (key, parsed) in read {
                let (mut want, mut got) = (Default::default(), Default::default());
                paths(&raw[key], String::new(), &mut want);
                paths(&parsed, String::new(), &mut got);
                let dropped: Vec<_> = want.difference(&got).collect();
                assert!(dropped.is_empty(), "{file}: {key} fields not read: {dropped:?}");
            }
        }
    }

    #[test]
    fn presets_are_safe_and_valid() {
        for (file, p) in factory_presets() {
            let mut hw = p.to_hardware();
            assert!(SafetyLimiter::default().enforce(&mut hw).is_empty(), "{file} trips the speaker saver");
            for c in &p.cables {
                c.validate().unwrap();
            }
        }
    }

    /// Values measured on the hardware; see reference/measured-response.md.
    #[test]
    fn sine_recipe_holds() {
        let s = pure_filtered_sine().patch.panels[0];
        assert_eq!(s.sg_waveform, SgWaveform::Triangle);
        assert_eq!(s.scale, OctaveFootage::Ft4, "4' is concert pitch on the FS");
        assert!(s.kbd_filter_balance < 0.0, "negative balance keeps low keys audible");
        assert!((0.1..=0.16).contains(&s.cutoff));
        assert_eq!(s.expand, 0.0);
    }

    /// No filter envelope, sustain 0 with a long decay, unison spread of 9 cents.
    #[test]
    fn fading_brass_dies_away_without_a_filter_sweep() {
        let p = fading_poly_brass().patch.panels;
        for panel in p {
            assert_eq!(panel.expand, 0.0);
            assert_eq!(panel.em_sustain, 0.0);
            assert_eq!(panel.em_decay, 1.0);
            assert_eq!(panel.scale, OctaveFootage::Ft8, "reaches a C2 bass from the C3 key");
            assert_eq!(panel.sg_waveform, SgWaveform::Sawtooth);
            // Stored as 7-bit MIDI steps, so compare within one step.
            let near = |a: f32, b: f32| (a - b).abs() < 1.0 / 127.0;
            assert!(near(panel.reso_intensity, 0.65), "presence lift as measured");
            for (got, want) in [(panel.reso_1, 0.71), (panel.reso_2, 0.77), (panel.reso_3, 0.83)] {
                assert!(near(got, want), "resonator band {got} vs {want}");
            }
        }
        let spread = p.iter().map(|x| x.fine_cents).fold(f32::MIN, f32::max) - p.iter().map(|x| x.fine_cents).fold(f32::MAX, f32::min);
        assert!((spread - 9.0).abs() < 1.6, "spread {spread}");
    }

    #[test]
    fn trance_lead_puts_a_quieter_square_31_semitones_over_the_saw() {
        let f = trance_lead();
        let [left, _, right] = f.patch.panels;
        assert_eq!((left.sg_waveform, left.scale), (SgWaveform::Sawtooth, OctaveFootage::Ft8));
        assert_eq!((right.sg_waveform, right.scale), (SgWaveform::Rectangle1, OctaveFootage::Ft2));
        // 8' to 2' is two octaves; COARSE +7 adds the fifth.
        assert_eq!(right.coarse_semitones - left.coarse_semitones, 7.0);
        let m = f.patch.mixer;
        assert!(m.ch1_on && !m.ch2_on && m.ch3_on);
        assert!(m.ch3_volume < m.ch1_volume, "at equal level the square overshoots the 6th harmonic");
        assert!(left.em_decay < 0.25 && left.em_sustain > 0.1, "a pluck that falls then holds, not a slow fade");
    }

    #[test]
    fn the_rave_lead_stacks_three_pwm_panels_and_swoops_without_cords() {
        let f = rave_swoop();
        let p = f.patch.panels;
        assert!(p.iter().all(|x| x.sg_waveform == SgWaveform::Pwm));
        assert_eq!(p.map(|x| x.scale), [OctaveFootage::Ft16, OctaveFootage::Ft8, OctaveFootage::Ft2]);
        let rates = p.map(|x| x.mg2_freq);
        assert!(rates[0] != rates[1] && rates[1] != rates[2], "each panel swirls at its own rate");
        assert!(f.cables.is_empty(), "the swoop is virtual");
        assert!(p.iter().all(|x| x.coarse_semitones == 0.0), "COARSE has room to start 5 semitones up");
        let s = f.note_swoop.unwrap();
        assert_eq!((s.semitones, s.time_ms, s.easing), (6.5, 1100, EasingCurve::EaseOutQuad), "fitted to the recording");
    }

    #[test]
    fn the_pulse_sequence_plays_its_own_rhythm_and_deepens_the_envelope() {
        let t = pulse_sequence_trajectory();
        assert_eq!(t.duration_ms, 25_000, "five times two bars of sixteen sixteenths at 96 BPM");
        let ons: Vec<(u8, u32)> = t
            .audition_notes
            .iter()
            .filter(|e| e.action == NoteAction::Hold)
            .map(|e| (e.notes[0], (e.time_norm * 160.0).round() as u32))
            .collect();
        assert_eq!(ons.len(), 60);
        // Key and the sixteenth it starts on.
        assert_eq!(ons[..7], [(74, 0), (69, 3), (65, 6), (67, 8), (72, 12), (64, 14), (70, 16)]);
        assert_eq!(ons[12], (74, 32), "the phrase comes round after two bars");
        let r = t.resolve(&SemanticPatch::default()).unwrap();
        let (start, end) = (r.sample(0.0), r.final_patch());
        for (a, b) in start.panels.iter().zip(end.panels) {
            assert!(a.expand == 0.0 && b.expand > 0.7 && b.cutoff > a.cutoff, "envelope depth grows");
            assert_eq!(a.peak, 0.0, "no resonance");
        }
        assert_eq!(r.sample(0.65).mixer.ch3_volume, 0.0, "octave-down layer waits");
        assert!(end.mixer.ch3_volume > 0.4);
        let mut held = 0i32;
        for e in &t.audition_notes {
            held += if e.action == NoteAction::Hold { 1 } else { -1 };
            assert!((0..=1).contains(&held), "one note at a time");
        }
    }

    #[test]
    fn the_swell_brass_is_mellow_with_a_measured_vibrato() {
        let f = mellow_swell_brass();
        let p = f.patch.panels;
        assert!(p.iter().all(|x| x.sg_waveform == SgWaveform::Triangle));
        assert_eq!(p.map(|x| x.scale), [OctaveFootage::Ft4, OctaveFootage::Ft4, OctaveFootage::Ft8], "octave below for depth");
        let m = f.patch.mixer;
        assert!(m.ch3_volume <= 0.4 && m.ch3_volume < m.ch1_volume.min(m.ch2_volume), "the octave below sits under the 4' pair");
        assert!(p.iter().all(|x| x.peak == 0.0 && (0.28..0.33).contains(&x.cutoff)), "fitted cutoff, no resonance");
        assert!(p[1].fine_cents - p[0].fine_cents >= 9.0, "detuned layers (fine quantizes 5 to 4.7)");
        let steps = p.map(|x| (x.sg_mod_mg1 * 127.0).round() as u8);
        assert!(p.iter().all(|x| x.sg_mod_on), "vibrato switched on");
        assert_eq!(steps, [1, 3, 2], "per-panel MG1 depth steps fitted to each pot's dead zone");
        assert!(p[0].em_attack > 0.6, "slow swell");
    }

    /// MG1 pitch depth 0.04 is already +/-170 cents. The siren is MG1 used as
    /// a one-octave sweep on purpose: step 15, fitted to a 330 to 660 Hz
    /// render. The songbird's falling MG1 sawtooth is the chirp itself, step
    /// 7, fitted to a 4.5 to 4.7 semitone fall in its render. The crystal
    /// chime and the circuit bubbles run MG1 at audio rate (about 425 Hz, and
    /// 93 to 390 Hz), where the depth sets FM sidebands, not a vibrato: step 8
    /// on the chime's LEFT body, fitted to its sideband levels, and step 15 on
    /// the bubbles, fitted to the first sideband pair.
    fn mg1_depth_limit(name: &str) -> f32 {
        match name {
            "Arcade Siren Sweep" => 16.0 / 127.0,
            "Circuit Bubbles" => 15.0 / 127.0,
            "New Age Crystal Chime" => 8.0 / 127.0,
            "Chirping Songbird" => 7.0 / 127.0,
            _ => 0.04,
        }
    }

    /// Presets whose depth over 0.04 is allowed only while MG1 runs at audio rate.
    const AUDIO_RATE_FM: [&str; 2] = ["Circuit Bubbles", "New Age Crystal Chime"];
    /// MG1 FREQUENCY step 89, about 93 Hz: the slowest rate the bubbles' glide reaches.
    const AUDIO_RATE_FLOOR: f32 = 89.0 / 127.0;

    /// Every place a preset's MG1 pitch depth breaks its limit, in the start
    /// patch and in each segment between trajectory keyframes. Easing curves
    /// stay between their endpoints, so a segment's two ends bound it.
    fn mg1_depth_faults(file: &str, p: &PresetFile) -> Vec<String> {
        let limit = mg1_depth_limit(&p.name);
        let audio_rate = AUDIO_RATE_FM.contains(&p.name.as_str());
        let mut points = vec![(0.0, p.patch)];
        if let Some(t) = &p.trajectory {
            points.extend(t.resolve(&p.patch).unwrap().keyframe_patches());
        }
        let segments: Vec<(usize, usize)> = match points.len() {
            1 => vec![(0, 0)],
            n => (1..n).map(|i| (i - 1, i)).collect(),
        };
        let mut faults = Vec::new();
        for (a, b) in segments.into_iter().map(|(i, j)| (&points[i], &points[j])) {
            for (i, (pa, pb)) in a.1.panels.iter().zip(&b.1.panels).enumerate() {
                if !(pa.sg_mod_on || pb.sg_mod_on) {
                    continue;
                }
                let depth = pa.sg_mod_mg1.max(pb.sg_mod_mg1);
                if depth > limit {
                    faults.push(format!("{file}: panel {} MG1 depth {depth} over {limit} by t {}", i + 1, b.0));
                }
                let rate = pa.mg1_freq.min(pb.mg1_freq);
                if audio_rate && depth > 0.04 && rate < AUDIO_RATE_FLOOR {
                    faults.push(format!("{file}: panel {} MG1 depth {depth} at sub-audio rate {rate} by t {}", i + 1, b.0));
                }
            }
        }
        faults
    }

    #[test]
    fn mg1_pitch_depths_stay_musical() {
        let faults: Vec<String> = factory_presets().iter().flat_map(|(file, p)| mg1_depth_faults(file, p)).collect();
        assert!(faults.is_empty(), "{faults:#?}");
    }

    #[test]
    fn mg1_depth_check_reads_trajectory_keyframes() {
        let all = factory_presets();
        let find = |name: &str| all.iter().find(|(_, p)| p.name == name).unwrap().clone();
        let push = |p: &mut PresetFile, target: serde_json::Value| {
            let k: TrajectoryKeyframe =
                serde_json::from_value(serde_json::json!({"time_norm": 0.5, "patch_target": target})).unwrap();
            p.trajectory.as_mut().unwrap().keyframes.push(k);
        };
        let (file, mut gfunk) = find("G-Funk Gliding Whine Line");
        assert!(mg1_depth_faults(file, &gfunk).is_empty());
        push(&mut gfunk, serde_json::json!({"panel_2": {"sg_mod_on": true, "sg_mod_mg1": 0.06}}));
        assert_eq!(mg1_depth_faults(file, &gfunk).len(), 2, "both segments around the raised keyframe");
        let (file, mut bubbles) = find("Circuit Bubbles");
        assert!(mg1_depth_faults(file, &bubbles).is_empty());
        push(&mut bubbles, serde_json::json!({"panel_1": {"mg1_freq": 0.5}}));
        let faults = mg1_depth_faults(file, &bubbles);
        assert!(faults.iter().any(|f| f.contains("sub-audio")), "{faults:#?}");
    }

    #[test]
    fn the_cluster_lands_one_panel_at_a_time_on_a_wide_e_flat_chord() {
        let t = cluster_to_chord_trajectory();
        assert_eq!(t.duration_ms, 14_000);
        let r = t.resolve(&SemanticPatch::default()).unwrap();
        let start = r.sample(0.0);
        let end = r.final_patch();
        assert!(start.panels.iter().flat_map(|p| p.temperament_cents).any(|c| c.abs() > 50.0));
        assert_eq!(end.panels.map(|p| p.scale), [OctaveFootage::Ft4, OctaveFootage::Ft4, OctaveFootage::Ft16]);
        for p in end.panels {
            assert_eq!(p.coarse_semitones, 0.0);
            assert!((p.temperament_cents[10] - 1.96).abs() < 0.5, "Bb, a just fifth = {}", p.temperament_cents[10]);
            assert_eq!(p.temperament_cents[3], 0.0, "Eb, the root");
            assert!(p.sg_mod_mg1 < 0.01);
        }
        // Which panels are home, at each landing and just before it.
        let home = |at: f32| r.sample(at).panels.map(|p| p.coarse_semitones == 0.0 && p.sg_mod_mg1 < 0.001);
        assert_eq!([0.25, 0.5, 0.6, 0.65, 0.75, 0.8].map(home), [
            [false; 3],
            [true, false, false],
            [true, false, false],
            [true, true, false],
            [true, true, false],
            [true; 3],
        ]);
        assert_eq!(start.mixer.ch3_volume, 0.0, "the 16' bass swells in later");
        let ends = [end.mixer.ch1_volume, end.mixer.ch2_volume, end.mixer.ch3_volume];
        assert!(ends[2] > 0.5);
        // The loudest levels measured clear of the level guard. Seen failing at 0.78 / 0.78 / 0.8,
        // where a take peaked over its ceiling.
        assert!(ends.iter().all(|v| *v <= 0.53), "{ends:?}");
        let mut events = r.events_in(None, 1.0);
        assert_eq!(events.next().unwrap().cluster.notes, OPENING_CLUSTER.to_vec());
        assert_eq!(events.next().unwrap().cluster.action, NoteAction::Release);
        assert_eq!(events.next().unwrap().cluster.notes, LANDING_CHORD.to_vec());
    }
}
