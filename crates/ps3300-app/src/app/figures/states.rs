//! Fixed states of the modes' looks, the tape and the rings, for the pictures and the tests: at rest, a
//! quiet moment, a usual one, and the fullest one there is. The trails were worked out once by running
//! the modes on made-up voices.

use ps3300_core::voice_match::BAND_MIDDLES_DB;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum State {
    Rest,
    Quiet,
    Typical,
    Extreme,
}

pub(super) const ALL: [State; 4] = [State::Rest, State::Quiet, State::Typical, State::Extreme];

/// The look of the mode called `name`.
pub(in crate::app) fn state(name: &str, state: State) -> Look {
    match name {
        "SING" => Look::Sing(sing(state)),
        "ROBOT" => Look::Robot(robot(state)),
        "CHIRP" => Look::Chirp(chirp(state)),
        "VOCODER" => Look::Vocoder(vocoder(state)),
        "TALKBOX" => Look::Talkbox(talkbox(state)),
        "VOICE" => Look::Voice(voice(state)),
        "MATCH" => Look::Match(matched(state)),
        "WEIRD" => Look::Weird(weird(state)),
        _ => panic!("no mode {name}"),
    }
}

fn notes(on: &[usize]) -> Notes {
    std::array::from_fn(|i| on.contains(&i))
}

fn heard(at: f32, level: f32, trail: &[(f32, f32)]) -> Option<Heard> {
    Some(Heard { at, level, gone: 0.0, trail: trail.to_vec() })
}

/// In C major, so the sharps are out.
fn sing(state: State) -> SingLook {
    let rest = SingLook { turn: Some(0.0), out: notes(&[1, 3, 6, 8, 10]), ..Default::default() };
    let chord = |turn, chosen: &[usize], bracket, voice| SingLook { turn: Some(turn), sounds: true, chosen: notes(chosen), bracket: Some(bracket), voice, ..rest.clone() };
    match state {
        State::Rest => rest,
        State::Quiet => chord(268.5, &[9, 0, 4], (234.0, 306.0), heard(268.5, 0.25, &[])),
        State::Typical => chord(8.0, &[0, 4, 7], (-21.0, 36.0), heard(10.5, 1.0, &[(3.0, 0.2), (6.5, 0.5)])),
        State::Extreme => chord(30.0, &[0, 4, 7], (-21.0, 36.0), heard(47.0, 1.0, &[(14.0, 0.1), (24.0, 0.25), (33.0, 0.4), (40.0, 0.6)])),
    }
}

fn robot(state: State) -> RobotLook {
    let holds = |line, voice| RobotLook { note: Some(0), sounds: true, chosen: notes(&[0]), bracket: Some((-60.0, 60.0)), line, voice };
    match state {
        State::Rest => RobotLook { note: Some(0), ..Default::default() },
        State::Quiet => holds(None, heard(-6.0, 0.25, &[])),
        State::Typical => holds(None, heard(33.0, 1.0, &[(17.0, 0.2), (25.0, 0.5)])),
        State::Extreme => holds(Some(Line { end: 60.0, way: 36.0, far: 0.6, gone: 0.0 }), heard(96.0, 1.0, &[(48.0, 0.15), (66.0, 0.3), (82.0, 0.55)])),
    }
}

fn chirp(state: State) -> ChirpLook {
    let plays = |level, swing, bracket, path: &[f32]| ChirpLook {
        note: Some(path[0]),
        sounds: true,
        level,
        swing,
        path: path.iter().enumerate().map(|(i, &note)| (i as f32 * 0.01, note)).collect(),
        bracket: Some(bracket),
        key: Some(90),
        voice: None,
    };
    match state {
        State::Rest => ChirpLook { note: Some(48.0),..Default::default() },
        State::Quiet => plays(0.7826, 0.0, (94.9287, 100.5104), &[98.04, 98.47, 98.84, 99.19, 99.45, 99.64, 99.71, 99.57, 99.06, 98.08, 96.5]),
        State::Typical => plays(
            0.9046,
            2.1171,
            (66.4479, 99.7673),
            &[
                92.55, 92.90, 93.32, 93.90, 94.77, 95.92, 97.39, 95.28, 96.88, 98.97, 97.30, 94.96, 91.36, 91.49, 91.62, 91.73, 91.95, 92.13, 91.88, 91.66,
                91.35, 91.62, 91.11, 90.47, 89.65, 89.53, 89.36, 89.12, 88.87, 88.58, 88.33, 87.98, 87.56, 86.98, 86.32, 85.56, 84.99, 84.18, 82.99, 81.41,
                79.46, 76.76, 72.67, 67.25, 67.25,
            ],
        ),
        State::Extreme => plays(
            0.8682,
            4.4928,
            (74.4722, 111.9904),
            &[
                103.44, 104.67, 106.19, 110.13, 109.34, 110.36, 110.37, 110.33, 108.23, 106.27, 103.58, 101.38, 98.36, 93.04, 98.06, 105.28, 108.48, 111.19,
                108.36, 103.99, 98.00, 89.65, 77.78, 77.24, 76.36, 75.27,
            ],
        ),
    }
}

/// CHIRP with a voice and no key: the lamp is the voice, two octaves up.
pub(in crate::app) fn chirp_by_voice() -> ChirpLook {
    ChirpLook { note: Some(83.0), sounds: true, level: 0.8, bracket: Some((72.0, 86.0)), voice: heard(79.2, 1.0, &[(77.6, 0.3), (78.3, 0.5)]), ..Default::default() }
}

fn vocoder(state: State) -> VocoderLook {
    let rest = VocoderLook { out: Some(VOCODER_FLOOR_DB), words: Some([0.0; 12]), ..Default::default() };
    let speaks = |db, out, sounds| VocoderLook { out: Some(out), sounds, voice: heard(db, 1.0, &[]), ..rest.clone() };
    match state {
        State::Rest => rest,
        State::Quiet => speaks(-46.0, -145.0, false),
        State::Typical => VocoderLook {
            words: Some([0.4247, 0.5045, 0.6173, 0.8, 0.689, 0.5001, 0.4347, 0.374, 0.1904, 0.0773, 0.0, 0.0]),
            ..speaks(-9.0, -9.0, true)
        },
        State::Extreme => speaks(-38.5, -47.6186, true),
    }
}

pub(super) fn tape(state: State) -> LoopLook {
    const LAYERS: [&[(f32, f32)]; 7] = [
        &[(0.0268, 0.1437), (0.2916, 0.4145), (0.5704, 0.6394), (0.7515, 0.8977)],
        &[(0.0128, 0.0921), (0.1321, 0.1986), (0.2548, 0.2984), (0.4312, 0.4729), (0.5361, 0.5903), (0.6505, 0.7065), (0.7608, 0.8336), (0.88, 0.923)],
        &[(0.0934, 0.2757), (0.4526, 0.6616), (0.7777, 0.984)],
        &[(0.0339, 0.1129), (0.236, 0.3087), (0.3714, 0.4522), (0.5138, 0.5896), (0.7139, 0.8084), (0.8404, 0.9023)],
        &[(0.0371, 0.3001), (0.6429, 0.8637)],
        &[(0.0096, 0.1158), (0.2587, 0.3839), (0.4244, 0.4949), (0.6661, 0.7687), (0.8273, 0.932)],
        &[
            (0.0174, 0.0506),
            (0.0885, 0.1382),
            (0.1669, 0.2045),
            (0.2837, 0.3072),
            (0.3541, 0.3955),
            (0.4182, 0.4517),
            (0.5264, 0.5623),
            (0.6105, 0.6365),
            (0.6756, 0.7001),
            (0.769, 0.8206),
            (0.8555, 0.9021),
            (0.9311, 0.9768),
        ],
    ];
    let runs = |length, at, layers: usize, take| LoopLook { length, at, on: true, layers: LAYERS[..layers].iter().map(|l| l.to_vec()).collect(), undone: 0, take };
    match state {
        State::Rest => LoopLook::default(),
        State::Quiet => runs(8.0, 2.4, 1, None),
        State::Typical => runs(8.0, 5.1, 2, Some((1.0, 4.1))),
        State::Extreme => runs(24.0, 21.0, 7, Some((2.0, 19.0))),
    }
}

fn talkbox(state: State) -> TalkboxLook {
    let speaks = |sent, heard: [f32; 3], word: Option<usize>| TalkboxLook { sent: Some(sent), heard: heard.map(Some), gone: [0.0; 3], sounds: word.is_some(), word };
    match state {
        State::Rest => TalkboxLook { sent: Some([525.0, 1439.7, 2486.5]), ..Default::default() },
        State::Quiet => speaks([484.5, 1180.2, 2390.4], [480.0, 1180.0, 2400.0], None),
        State::Typical => speaks([723.5, 1090.1, 2486.5], [698.1, 1214.7, 2460.2], Some(2)),
        State::Extreme => speaks([287.6, 1134.2, 2390.4], [277.1, 1801.9, 2797.6], Some(0)),
    }
}

fn voice(state: State) -> VoiceLook {
    let speaks = |sent, heard, sounds| VoiceLook { sent: Some(sent), heard, gone: [0.0; 3], sounds };
    match state {
        State::Rest => VoiceLook { sent: Some([0.5791, 0.3902, 0.5]), ..Default::default() },
        State::Quiet => speaks([0.2347, 0.1261, 0.5], [Some(0.2167), Some(0.0958), None], [true, false, false]),
        State::Typical => speaks([0.7357, 0.2912, 0.5], [Some(0.8366), Some(0.1591), None], [true, true, false]),
        State::Extreme => speaks([0.5791, 0.5883, 0.7333], [None, None, Some(0.9)], [false, false, true]),
    }
}

fn matched(state: State) -> MatchLook {
    match state {
        State::Rest => MatchLook { synth: Some(BAND_MIDDLES_DB), resonators: Some([0.5; 9]), ..Default::default() },
        State::Quiet => MatchLook {
            synth: Some([12.3348, -4.0941, -14.4081]),
            voice: Some([12.2185, -3.6745, -14.6532]),
            gone: 0.0,
            sounds: false,
            resonators: Some([0.3258, 0.3314, 0.3381, 0.6456, 0.6843, 0.4752, 0.4906, 0.6811, 0.5023]),
        },
        State::Typical => MatchLook {
            synth: Some([6.5062, 2.3009, -12.0602]),
            voice: Some([6.0595, 2.8671, -11.9564]),
            gone: 0.0,
            sounds: true,
            resonators: Some([0.538, 0.9583, 0.5538, 0.4694, 0.7678, 0.7237, 0.4679, 0.6993, 0.9579]),
        },
        State::Extreme => MatchLook {
            synth: Some([4.1353, 3.4686, -9.6715]),
            voice: Some([2.5706, 3.7191, -7.5749]),
            gone: 0.0,
            sounds: true,
            resonators: Some([0.5579, 0.9582, 0.5707, 0.5277, 0.7821, 0.7434, 0.573, 0.6696, 0.9444]),
        },
    }
}

fn weird(state: State) -> WeirdLook {
    let rest = [0.5, 0.55, 0.45, 0.5, 0.125, 0.6, 0.015, 0.8, 0.7];
    let runs = |wild, lead: usize, bracket, knobs: [&[u8]; 9]| WeirdLook {
        sounds: true,
        knobs: knobs.map(|trail| trail.iter().map(|&cc| f32::from(cc) / 127.0).collect()),
        grown: std::array::from_fn(|i| if i == lead { 1.0 } else { 0.0 }),
        bracket: Some(bracket),
        wild,
    };
    match state {
        State::Rest => WeirdLook { knobs: rest.map(|turn| vec![turn]), ..Default::default() },
        State::Quiet => runs(
            0.1371,
            5,
            (0.351, 0.849),
            [
                &[36, 36, 35, 35, 35, 34, 34, 34, 34, 33, 33, 33, 33, 32, 32, 32, 31, 31, 31, 31, 30, 30, 30, 29, 29, 29, 29, 28, 28, 28, 28, 27, 27, 27, 26, 26, 26, 26, 25, 25, 25, 25, 24, 24, 24],
                &[63, 63, 63, 63, 64, 64, 64, 64, 64, 65, 65, 65, 65, 65, 65, 65, 66, 66, 66, 66, 66, 66, 67, 67, 67, 67, 67, 67, 68, 68, 68, 68, 69, 69, 69, 70, 70, 70, 71, 71, 72, 72, 73, 73, 74],
                &[35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 46, 47, 48, 49, 51, 52, 53, 55, 56, 57, 58, 60, 61, 62, 64, 65, 66, 68, 69, 70, 71, 72, 74, 75, 76, 77, 78, 79, 80, 81, 82, 82, 83, 84, 85],
                &[40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 84, 84, 84, 84, 84, 84, 84, 84, 84],
                &[22, 22, 22, 22, 22, 22, 22, 22, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22],
                &[61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 61, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 104, 49],
                &[2; 45],
                &[98, 98, 98, 98, 98, 99, 99, 99, 99, 99, 99, 99, 99, 100, 100, 100, 100, 100, 100, 100, 100, 101, 101, 101, 101, 101, 101, 101, 102, 102, 102, 102, 102, 102, 102, 102, 103, 103, 103, 103, 103, 103, 103, 103, 103],
                &[109, 109, 109, 108, 108, 107, 107, 106, 106, 105, 105, 104, 104, 103, 103, 102, 102, 101, 101, 100, 100, 99, 99, 98, 98, 98, 97, 97, 97, 97, 96, 96, 96, 96, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95, 95],
            ],
        ),
        State::Typical => runs(
            0.4309,
            3,
            (0.1125, 0.8875),
            [
                &[59, 58, 58, 58, 58, 57, 57, 57, 57, 56, 56, 56, 55, 55, 55, 54, 54, 54, 53, 53, 53, 52, 52, 52, 52, 51, 51, 51, 51, 51, 51, 51, 51, 51, 51, 52, 53, 54, 56, 57, 59, 61, 63, 65, 67],
                &[64, 64, 64, 63, 62, 61, 60, 58, 56, 55, 53, 51, 49, 48, 47, 47, 47, 48, 49, 50, 52, 53, 55, 56, 57, 59, 60, 61, 61, 62, 63, 63, 63, 64, 64, 64, 63, 63, 63, 62, 61, 60, 59, 57, 56],
                &[89, 88, 87, 86, 85, 84, 83, 81, 80, 79, 78, 76, 75, 74, 73, 72, 71, 70, 69, 69, 68, 68, 68, 68, 68, 68, 69, 69, 70, 71, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 81, 82, 83, 83],
                &[46, 46, 46, 46, 46, 98, 98, 98, 98, 98, 98, 98, 98, 98, 98, 98, 98, 98, 98, 98, 98, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 40, 61, 61, 61, 61, 61, 61, 61, 61],
                &[27, 27, 27, 27, 27, 27, 5, 5, 5, 5, 5, 5, 5, 5, 5, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5],
                &[89, 89, 89, 89, 89, 89, 89, 96, 96, 96, 96, 96, 96, 96, 96, 96, 96, 92, 92, 92, 92, 92, 92, 92, 92, 92, 92, 92, 77, 77, 77, 77, 77, 77, 77, 77, 77, 77, 99, 99, 99, 99, 99, 99, 99],
                &[3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3],
                &[87, 88, 90, 91, 92, 94, 96, 97, 99, 101, 102, 104, 105, 107, 108, 109, 110, 111, 112, 112, 112, 112, 111, 111, 110, 109, 108, 106, 105, 103, 102, 100, 98, 96, 95, 93, 91, 90, 88, 87, 86, 85, 84, 83, 83],
                &[89, 89, 88, 88, 87, 86, 85, 83, 81, 79, 77, 74, 71, 68, 66, 64, 63, 63, 63, 64, 66, 68, 70, 72, 74, 76, 78, 79, 80, 82, 82, 83, 84, 85, 85, 86, 86, 86, 87, 87, 87, 88, 88, 89, 90],
            ],
        ),
        State::Extreme => runs(
            0.8545,
            3,
            (0.0, 1.0),
            [
                &[95, 87, 79, 73, 69, 68, 70, 74, 80, 87, 94, 101, 107, 111, 113, 113, 111, 107, 103, 99, 95, 91, 88, 86, 85, 81, 72, 61, 49, 37, 25, 16, 9, 7, 8, 11, 14, 18, 22, 26, 30, 32, 34, 35, 38],
                &[61, 56, 49, 42, 40, 44, 51, 56, 60, 62, 63, 62, 59, 54, 47, 42, 42, 46, 52, 56, 59, 61, 61, 59, 55, 49, 44, 42, 45, 50, 55, 58, 61, 64, 68, 77, 90, 105, 108, 98, 87, 80, 76, 73, 72],
                &[89, 90, 79, 62, 43, 28, 22, 25, 30, 37, 43, 46, 48, 55, 63, 72, 77, 78, 81, 85, 90, 93, 94, 88, 77, 63, 52, 46, 49, 56, 66, 75, 81, 81, 81, 80, 79, 78, 78, 77, 77, 77, 77, 77, 78],
                &[28, 4, 4, 4, 4, 4, 63, 63, 63, 63, 63, 63, 40, 40, 40, 40, 40, 40, 16, 16, 16, 16, 16, 16, 59, 59, 59, 59, 59, 59, 18, 18, 18, 18, 18, 18, 27, 27, 27, 27, 27, 127, 127, 127, 127],
                &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 32, 32, 32, 32, 0, 0, 0, 0, 0, 32, 32, 32, 32, 32, 0, 0, 0, 0, 0, 32, 32, 32, 32, 32, 0, 0, 0, 0, 0, 32, 32, 32, 32, 32],
                &[77, 77, 77, 77, 92, 92, 92, 92, 92, 93, 93, 93, 93, 97, 97, 97, 97, 40, 40, 40, 40, 82, 82, 82, 82, 85, 85, 85, 85, 85, 42, 42, 42, 42, 71, 71, 71, 71, 44, 44, 44, 44, 78, 78, 78],
                &[1, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 4, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2],
                &[100, 100, 99, 99, 99, 99, 99, 99, 99, 99, 99, 100, 100, 100, 101, 101, 101, 101, 102, 104, 106, 108, 110, 111, 111, 113, 115, 118, 120, 122, 123, 121, 116, 108, 99, 91, 84, 82, 83, 87, 93, 100, 106, 110, 112],
                &[89, 80, 64, 60, 72, 81, 85, 87, 88, 91, 99, 113, 117, 107, 98, 94, 92, 93, 97, 106, 115, 111, 102, 97, 94, 95, 100, 109, 114, 109, 101, 96, 93, 87, 74, 58, 64, 77, 83, 86, 88, 89, 90, 95, 107],
            ],
        ),
    }
}

pub(super) fn rings(state: State) -> RingsLook {
    let holds = |cents, keys: &[usize], light: &[(usize, f32)], rate, bracket, heard| RingsLook {
        cents,
        sounds: [notes(keys); 3],
        light: std::array::from_fn(|note| light.iter().find(|(n, _)| *n == note).map_or(1.0, |(_, light)| *light)),
        rate: Some(rate),
        bracket: Some(bracket),
        heard,
        ..Default::default()
    };
    match state {
        State::Rest => RingsLook::default(),
        State::Quiet => {
            let look = holds([[0.0; 12], [1.6; 12], [0.0; 12]], &[9], &[(9, 0.7976)], 0.2034, (0.05, 0.5468), None);
            RingsLook { sounds: [notes(&[9]), notes(&[9]), notes(&[])], ..look }
        }
        State::Typical => holds([[0.0; 12], [7.0; 12], [3.0; 12]], &[0, 4, 7], &[(0, 0.7818), (4, 0.672), (7, 0.5637)], 1.06, (0.6516, 1.4683), Some(0.9858)),
        State::Extreme => holds(
            [
                [0.0, 11.7, 3.9, 15.6, -13.7, -2.0, -9.8, 2.0, 13.7, -15.6, 17.6, -11.7],
                [27.0; 12],
                [16.5, 13.5, 10.5, 7.5, 4.5, 1.5, -1.5, -4.5, -7.5, -10.5, -13.5, -16.5],
            ],
            &[0, 2, 3, 5, 6, 10],
            &[(3, 0.0869)],
            4.1122,
            (0.05, 8.6854),
            None,
        ),
    }
}
