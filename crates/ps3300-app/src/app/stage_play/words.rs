//! Every word the page says of a mode, in one table, with what the two order rows print, why a panel is
//! shut, and the app's own news in the few words there is room for.
//!
//! The words are taken from what the modes' policies do (`ps3300_core::policy::stage_mode`) and from
//! docs/tools/voice-and-stage.md. Every mode sounds from the keys alone, with a voice as something
//! added. An agent's own policy under a mode's name may keep the keys silent until a voice comes
//! ([`Player::voice_first`]), and the page says that in place of them. Change a rule there and its line
//! here is the one to change. The temporary analog variations start from speech alone.

use ps3300_core::cc::{NOTE_MIN, PITCH_CLASS_NAMES};

use super::{Look, NoMic, Plays, Player, Trouble, View, WordsTo};
use crate::app::stage_switch::{NO_MIC, PANICKED, StageMode};

/// What the page says of one mode.
pub(in crate::app) struct Words {
    pub mode: StageMode,
    /// Under PRESS A KEY; under the notes held; and under them while a voice is heard too.
    pub key: &'static str,
    pub held: &'static str,
    pub both: &'static str,
    /// The voice's order, and the line under it. No order: a voice does nothing in this mode.
    pub order: &'static str,
    pub voice: &'static str,
    /// Under HEARD, with no key held and with one.
    pub heard: &'static str,
    pub heard_held: &'static str,
    /// On its button, while the pointer rests there.
    pub hint: &'static str,
}

/// Short exercises for a player still in PATCH. No need to start the
/// microphone or replace the patch just to discover what a button does.
pub(super) fn exercise(mode: StageMode) -> [&'static str; 2] {
    match mode {
        StageMode::Witness => ["Hold C and G on the synth.", "Slide right for major. Let go of the slide for minor."],
        StageMode::Sentence => ["Press a key to hear it there.", "Each key plays it at its own pitch."],
        StageMode::Off => ["Point at a mode or use Tab for a playing tip.", "Start with CHIRP for chirps or SING for chords."],
        StageMode::Vocoder => ["Wear headphones. Hold a chord and speak.", "Listen for words at the WORDS output."],
        StageMode::Chirp => ["Tap low and high keys for different chirps.", "Release the keys and talk to whistle."],
        StageMode::Weird => ["Hold a key. Higher keys move the dials faster.", "Let go and sing a note. Try singing louder."],
        StageMode::Talkbox => ["Hold a note and say OO, AH, then EE.", "Listen for the note getting brighter."],
        StageMode::Voice => ["Hold a chord and stretch out an S sound.", "Listen for the hiss on RIGHT."],
        StageMode::Match => ["Sing a note, then play a different one.", "Keep singing to shape the key with your tone."],
        StageMode::Robot => ["Hold a key and slide your voice up.", "The pitch stays fixed with an octave below."],
        StageMode::Sing => ["Sing one steady note, first softly, then louder.", "Listen for one line opening into a chord."],
        StageMode::Movement => ["Hold a key and the movement plays on it.", "Lift it and press again to hear it from the top."],
    }
}

/// In the order of the mode buttons.
pub(in crate::app) const WORDS: [Words; 9] = [
    Words {
        mode: StageMode::Off,
        key: "it plays the patch as it stands",
        held: "the patch as it stands",
        both: "the patch as it stands",
        order: "",
        voice: "",
        heard: "",
        heard_held: "",
        hint: "Play the patch as it stands. Release the keys before changing modes so Stage can restore the fine settings",
    },
    Words {
        mode: StageMode::Vocoder,
        key: "the synth holds the chord",
        held: "the synth holds the chord",
        both: "your words are on these notes",
        order: "TALK",
        voice: "your words, ",
        heard: "it says your words on your own note",
        heard_held: "it says your words",
        hint: "Hold a chord and talk: your words come out on its notes. With no key down they are on the note you speak or sing. \
               The words play where WORDS says, and not on the synth, so wear headphones: the microphone would hear them",
    },
    Words {
        mode: StageMode::Chirp,
        key: "each key starts a new phrase",
        held: "play faster and it gets wilder",
        both: "play faster and it gets wilder",
        order: "TALK",
        voice: "with no key down, your mouth whistles",
        heard: "it whistles as your mouth moves",
        heard_held: "the keys come first",
        hint: "Play a key for whistles, chirps and swoops. High keys talk high, and F#6 has a voice of its own. \
               For voice control choose OPEN MIC in SET UP and lift the keys. Use multi-channel mode",
    },
    Words {
        mode: StageMode::Weird,
        key: "a key sets the pitch",
        held: "higher keys speed up three dials",
        both: "higher keys speed up three dials",
        order: "TALK",
        voice: "louder is wilder",
        heard: "your voice can set the pitch",
        heard_held: "louder is wilder",
        hint: "Play a key or sing a note. Held keys take over the pitch. The nine dials show LEFT even between notes. \
               Higher keys speed up the KEYS row. Sing louder for wider swings",
    },
    Words {
        mode: StageMode::Talkbox,
        key: "each key says a syllable",
        held: "the patch, through a mouth",
        both: "the patch, through your mouth",
        order: "TALK",
        voice: "your mouth shapes the notes",
        heard: "your mouth is ready for a key",
        heard_held: "your mouth shapes the notes",
        hint: "Hold keys and move your mouth: the notes are the patch's, and their vowels are yours. OO is closed and dark, AH is \
               open, EE is bright. The louder you are, the louder they are",
    },
    Words {
        mode: StageMode::Voice,
        key: "it plays the notes on LEFT and CENTER",
        held: "the notes, on LEFT and CENTER",
        both: "the notes, on LEFT and CENTER",
        order: "TALK",
        voice: "your voice opens each panel",
        heard: "your voice is ready for a key",
        heard_held: "your voice opens each panel",
        hint: "Hold keys and talk. Your voice has a panel for each of three parts: the low on LEFT, the middle on CENTER, and the \
               hiss of an S on RIGHT. It needs the synth in multi-channel mode",
    },
    Words {
        mode: StageMode::Match,
        key: "it plays your notes in its own tone",
        held: "it plays these notes",
        both: "these notes, in your tone",
        order: "TALK",
        voice: "it takes on the tone of your voice",
        heard: "it plays the note you sing",
        heard_held: "it takes on the tone of your voice",
        hint: "Hold keys and talk or sing: the three panels together take on the tone of your voice. With no key down it plays the \
               note you sing",
    },
    Words {
        mode: StageMode::Robot,
        key: "it holds the note, flat as a machine",
        held: "flat, and it never bends",
        both: "flat, and it never bends",
        order: "TALK",
        voice: "a machine says it",
        heard: "it steps after your voice",
        heard_held: "a machine says it on these notes",
        hint: "Keys pick the notes, and a machine says your words on them, flat, with an octave under it. With no key down it holds \
               one note until your voice has moved well away, and then steps to the next",
    },
    Words {
        mode: StageMode::Sing,
        key: "it plays the chord on that key",
        held: "the chord on this key",
        both: "it sounds with your chord",
        order: "SING",
        voice: "it plays the chord on your note",
        heard: "the chord on your note",
        heard_held: "the chord on your note",
        hint: "It plays the chord that goes with your note, in the key KEY has. The chord bends with your voice and takes its \
               vowels. A soft note is one line, and a louder one opens the chord. It needs the synth in multi-channel mode",
    },
];

/// What a voice adds, over the mode buttons: the first and the last button of a bracket, by their
/// places in [`WORDS`], and its word. PATCH takes no voice. Over them all, on a bracket from the first
/// of them to the last, stands [`VOICE_ADDS`].
pub(in crate::app) const BRACKETS: [(usize, usize, &str); 5] = [(1, 1, "WORDS"), (2, 2, "WHISTLES"), (3, 3, "WILDNESS"), (4, 7, "THE TONE OF YOUR VOICE"), (8, 8, "CHORDS")];
pub(in crate::app) const VOICE_ADDS: &str = "VOICE ADDS";

/// VOCODER's keys while the character is all breath.
const ONLY_BREATH: &str = "this character is breath, with no note";
/// Under the notes held while the run's own policy keeps them silent ([`Player::waits`]), and under the
/// order for a key in such a mode.
// A quiet synth input can mean a disconnected cable or the wrong input.
pub(super) const QUIET_RETURN: &str = "CHECK SYNTH AUDIO INPUT AND CABLE";
const WAITS: &str = "it waits for your voice";
const VOICE_FIRST: &str = "it sounds with your voice";
/// Before the keys' line in an agent's mode, where the page's own keyboard only shows
/// ([`Player::plays_here`]).
const ON_THE_SYNTH: &str = "on the synth: ";

pub(in crate::app) fn of(mode: StageMode) -> &'static Words {
    if mode == StageMode::Witness {
        return &Words {
            mode: StageMode::Witness, key: "hold C and G on the synth", held: "hold only the two notes of a fifth",
            both: "", order: "", voice: "", heard: "", heard_held: "", hint: "Slide right for major, let go of the slide for minor. Release keys, then press PATCH to stop.",
        };
    }
    if mode == StageMode::Sentence {
        return &Words {
            mode: StageMode::Sentence, key: "the kept sound at that key", held: "the kept sound at this key",
            both: "", order: "", voice: "", heard: "", heard_held: "", hint: "Choose the sound and turn its dials in Start here, Transform. Press PATCH to stop.",
        };
    }
    if mode == StageMode::Movement {
        return &Words {
            mode: StageMode::Movement, key: "it plays the movement on that key", held: "the movement plays on the sound that is there",
            both: "", order: "", voice: "", heard: "", heard_held: "", hint: "Draw it in Macros, Movement on the front panel. Press PATCH to stop.",
        };
    }
    WORDS.iter().find(|w| w.mode == mode).expect("every mode has its words")
}

pub(in crate::app) fn title(mode: StageMode) -> String {
    if mode == StageMode::Off { "PATCH".into() } else { mode.label().to_uppercase() }
}

pub(in crate::app) fn key_name(key: u8) -> String {
    format!("{}{}", PITCH_CLASS_NAMES[usize::from(key % 12)], i32::from(key / 12) - 1)
}

/// How a row's print is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum Tells {
    /// What to do now.
    Order,
    /// The notes held.
    Notes,
    /// It has come, or how things stand.
    Fact,
    /// What may be done too.
    Offer,
}

/// Where a row comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum Way {
    Keys,
    Voice,
    /// Neither: the row says how things stand.
    None,
}

/// One order row.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::app) struct Row {
    pub way: Way,
    pub tells: Tells,
    pub text: String,
    pub line: String,
    /// The switch in its line is closed. None: the row has no line.
    pub closed: Option<bool>,
    /// The line is solid: the mode is silent without it.
    pub needed: bool,
}

/// The window's WEIRD policy can follow sung pitch or play keys alone.
/// An agent can supply its own policy under the same name.
fn weird_voice(at: &Player) -> bool {
    at.mode == StageMode::Weird && at.plays_here && at.voice.is_some() && !at.voice_first
}

/// Playing tips for the first key and while it is held. Match the resolved
/// character exactly because a lowercase alias can be a learned voice.
fn chirp_speed(at: &Player) -> Option<(&'static str, &'static str)> {
    if !at.owns_chirp() || at.set.chirp_chord_size || at.set.pending_character.is_some() {
        return None;
    }
    match at.set.characters.get(at.set.character?)?.as_str() {
        "Bright" => Some(("tap C6 for short, high chirps", "tap faster for a flurry of chirps")),
        "Low" => Some(("hold C6 for slow, low bends", "keep holding through the gaps")),
        "Bramble" => Some(("tap C6 and it chirps", "play faster and it takes fright")),
        _ => None,
    }
}

/// The optional figure in the recording guide. The same pair of keys
/// means "add F5" on the way in and "lift A5" on the way out. A different
/// chord is free playing and gets the normal highest-key advice instead.
pub(in crate::app) fn chord_cue(at: &Player) -> Option<(u8, &'static str)> {
    if !at.owns_chirp() || !at.set.chirp_chord_size || at.set.pending_character.is_some()
        || at.forgotten || at.waits || at.voice_first || at.quiet || at.setup.is_some() || at.view != View::Face
        || !matches!(at.set.characters.get(at.set.character?)?.as_str(), "Bright" | "Low")
    {
        return None;
    }
    Some(match at.held.as_slice() {
        [] => (84, "Try holding C6 on the synth"),
        [84] if at.lifting_chord => (84, "Let C6 ring for 2 s, then lift it"),
        [84] => (81, "Hold C6 for 2 s, then add A5"),
        [81, 84] if at.lifting_chord => (81, "Keep C6 down · lift A5 after 1 s"),
        [81, 84] => (77, "Hold both for 1 s, then add F5"),
        [77, 81, 84] => (77, "Hold all three for 2 s, then lift F5"),
        _ => return None,
    })
}

/// In Chord size the highest held key carries the phrase. Only suggest
/// another key below it when there is one left on this keyboard.
fn chirp_chord(at: &Player) -> String {
    if let Some((_, line)) = chord_cue(at) {
        return line.into();
    }
    let held = &at.held;
    let Some(&top) = held.iter().max() else {
        return "hold C6, then add two lower keys".into();
    };
    let note = key_name(top);
    match held.len() {
        1 if top == NOTE_MIN => "try C6 for room to add lower keys".into(),
        1 if top == NOTE_MIN + 1 => "add C3 · the phrase continues".into(),
        1 => format!("add keys below {note} · the phrase continues"),
        2 if top == NOTE_MIN + 1 => "lift the lower key · the phrase continues".into(),
        2 => format!("add a third key below {note} · same phrase"),
        _ => format!("lift keys below {note} · the phrase continues"),
    }
}

/// An assistant's run plays. PATCH ends it.
pub(super) const ASSISTANT_PLAYS: &str = "AN ASSISTANT IS PLAYING";
/// An assistant has the synth and no run of its own plays, so PATCH, already on, would change nothing.
pub(super) const ASSISTANT_HOLDS: &str = "AN ASSISTANT HAS THE SYNTH";

/// How a person takes over from an assistant's run. PATCH sends PANIC, which ends a loop too.
pub(super) fn take_over(at: &Player) -> &'static str {
    match at.looped.state {
        super::LoopState::Empty | super::LoopState::Stopped => "press PATCH to take over",
        _ => "press PATCH to take over. The loop stops too",
    }
}

/// What to do by hand when the app cannot quiet the synth. It goes before what went wrong.
const BY_HAND: &str = "Turn the synth's volume down by hand.";

/// The lines of a refusal or an alarm as the page prints them. What to do by hand is said once and
/// first: in the longer words of a line that has more to do, such as "then restart the app", else alone.
fn refusal(lines: &[String]) -> String {
    let said = lines.iter().map(|l| short(l)).collect::<Vec<_>>().join("\n");
    let without = said.replace(BY_HAND, "");
    let (more, rest): (Vec<&str>, Vec<&str>) =
        without.lines().map(str::trim).filter(|l| !l.is_empty()).partition(|l| l.starts_with(BY_HAND.trim_end_matches('.')));
    let alone = more.is_empty() && said.contains(BY_HAND);
    if more.is_empty() && !alone {
        return said;
    }
    alone.then_some(BY_HAND).into_iter().chain(more).chain(rest).collect::<Vec<_>>().join("\n")
}

/// What the page asks for or says has come, one row or two.
pub(in crate::app) fn rows(at: &Player) -> Vec<Row> {
    let words = of(at.mode);
    let fact = |text: &str, line: String| Row { way: Way::None, tells: Tells::Fact, text: text.into(), line, closed: None, needed: true };
    match &at.trouble {
        Trouble::None => {}
        // Said whole by the page, which has a button for it.
        Trouble::Refused { title, lines, .. } => return vec![fact(title, refusal(lines))],
        Trouble::Starting(what) => return vec![fact("STARTING", what.clone())],
        Trouble::Waiting(what) => return vec![fact("WAITING", what.clone())],
        Trouble::NoSynth if at.simulator && at.mode == StageMode::Off => return vec![fact("OFFLINE", "MIDI is off in this window".into())],
        Trouble::NoSynth => {
            let line = if at.mode == StageMode::Off { "switch it on, or connect its USB".into() } else { format!("{} starts when it is on", title(at.mode)) };
            return vec![Row { way: Way::Keys, closed: Some(false), ..fact("NO SYNTH", line) }];
        }
    }
    if at.mode == StageMode::Off && at.plays == Plays::AgentsMode {
        return vec![fact(ASSISTANT_PLAYS, take_over(at).into())];
    }
    let heard = at.heard && at.voice.is_some() && !words.order.is_empty();
    let held = !at.held.is_empty();
    if at.rests {
        let text = if held { "RELEASE THE KEYS" } else { "FINISHING" };
        return vec![Row {
            way: Way::Keys, tells: Tells::Order, text: text.into(), line: "your own sound comes back".into(), closed: Some(held), needed: true,
        }];
    }
    // WHISPER, and any voice with BREATH at its top, has no pitch, so the keys make no notes.
    let breath = at.mode == StageMode::Vocoder && at.set.voice.breath == 100;
    let by_size = at.owns_chirp() && at.set.chirp_chord_size;
    let (start, playing) = chirp_speed(at).unwrap_or((words.key, if heard { words.both } else { words.held }));
    let (tells, text, line) = if held {
        let line = if at.waits && !heard { WAITS } else if at.quiet { QUIET_RETURN } else if breath { ONLY_BREATH } else { playing };
        let cue = if !at.quiet && !at.waits { at.set.release_cue() } else { None };
        let line = cue.unwrap_or_else(|| {
            if by_size && !at.quiet && !at.waits { chirp_chord(at) } else { line.to_owned() }
        });
        (Tells::Notes, at.held.iter().map(|k| key_name(*k)).collect::<Vec<_>>().join(" "), line)
    } else if at.forgotten {
        (Tells::Order, "PRESS IT AGAIN".to_owned(), "a key that is still down was let go".to_owned())
    } else if by_size && !at.voice_first {
        (Tells::Order, "PRESS A KEY".to_owned(), chirp_chord(at))
    } else {
        let line = if breath { ONLY_BREATH } else if at.voice_first { VOICE_FIRST } else { start };
        (Tells::Order, "PRESS A KEY".to_owned(), format!("{}{line}", if at.plays_here { "" } else { ON_THE_SYNTH }))
    };
    let mut keys = Row { way: Way::Keys, tells, text, line, closed: Some(held), needed: true };
    if weird_voice(at) {
        keys.needed = false;
        if !held && !at.forgotten {
            if heard {
                keys.tells = Tells::Offer;
                keys.text = "OPTIONAL KEY".into();
                keys.line = "hold to take over the pitch".into();
            } else {
                keys.line = "or sing a note to set the pitch".into();
            }
        }
    }
    // The view deliberately stops reading the dials when the face is hidden.
    if at.mode == StageMode::Weird && at.view == View::Face && at.plays_here && !at.forgotten && !at.quiet && !at.waits
        && !matches!(&at.look, Some(Look::Weird(l)) if l.knobs.iter().any(|k| !k.is_empty()))
    {
        keys.line = "waiting for dial readings".into();
    }
    if at.mode == StageMode::Witness {
        let mut row = keys;
        if at.sent.iter().any(|s| !s.on) {
            row.line = "check panel switches in the mixer".into();
        } else if !held && !at.forgotten {
            row.text = "HOLD C + G".into();
            row.line = "play a fifth on the synth".into();
        } else if matches!(at.held.as_slice(), [a, b] if a.abs_diff(*b) == 7) {
            row.line = if at.sent[1..].iter().all(|s| s.volume == 0.0) {
                "release all keys, then try again"
            } else if at.sent[2].volume > at.sent[1].volume {
                "let go of the slide for minor"
            } else {
                "hold and slide right for major"
            }.into();
        }
        return vec![row];
    }
    if at.plays == Plays::Agent {
        return vec![fact(ASSISTANT_HOLDS, "pick a mode or press PANIC to take over".into()), Row { closed: None, ..keys }];
    }
    if let Some(variation) = at.analog {
        let (text, line) = if at.voice.is_none() {
            ("CHECK MIC", "open SET UP or choose PATCH to stop")
        } else if heard {
            ("MIC ACTIVE", "to end, press STOP or PATCH")
        } else if matches!(variation, super::Articulation::QuickSpeech | super::Articulation::StrongerSpeech) {
            ("SPEAK", "say “six red roses” at a normal pace")
        } else if variation == super::Articulation::BrightAir {
            ("SPEAK", "try “see, she, tea” on one pitch")
        } else {
            ("SPEAK", "try “ah, ee, oh” on one pitch")
        };
        let voice = Row {
            way: Way::Voice, tells: if heard { Tells::Fact } else { Tells::Order },
            text: text.into(), line: line.into(), closed: Some(heard), needed: true,
        };
        let mut keys = Row { needed: false, ..keys };
        if held {
            keys.line = if at.quiet { QUIET_RETURN } else { "release to follow your pitch" }.into();
        } else if !at.forgotten {
            keys.tells = Tells::Offer;
            keys.text = "OPTIONAL KEY".into();
            keys.line = "hold a key to choose the pitch".into();
        }
        return vec![voice, keys];
    }
    if words.order.is_empty() {
        return vec![keys];
    }
    // The key set, or under AUTO the one found.
    let key = at.sing_key.as_ref().filter(|_| at.mode == StageMode::Sing);
    let (tells, text, line) = if at.voice.is_none() {
        match at.no_mic {
            NoMic::Closed => (Tells::Offer, "MIC CLOSED", "SET UP, then OPEN MIC".to_owned()),
            NoMic::Opening => (Tells::Offer, "MIC OPENING", "the keys play meanwhile".to_owned()),
            // The header says why.
            NoMic::Missing(_) => (Tells::Fact, "NO MICROPHONE", "pick one in SET UP; the keys still play".to_owned()),
        }
    } else if !heard {
        use super::MonitorState::*;
        let line = match (at.mode, key) {
            (StageMode::Vocoder, _) if at.local_off() => "press OUTPUT to listen here".into(),
            (StageMode::Vocoder, _) => match at.monitor.state {
                Active if at.monitor.active.is_some() && at.monitor.active == at.words.synth =>
                    format!("{}from the synth's interface", words.voice),
                Active => format!("{}from this computer", words.voice),
                Fallback => "using the system output".into(),
                Failed | Stalled => "press OUTPUT to change device".into(),
                Unavailable => "check audio in SET UP".into(),
                Stopped | Off => "your words are not playing yet".into(),
                Starting | Opening | Waiting => "waiting for local output".into(),
            },
            (_, Some(key)) => format!("{}, in {key}", words.voice),
            _ => words.voice.into(),
        };
        (if at.voice_first { Tells::Order } else { Tells::Offer }, words.order, line)
    } else if let Some(key) = key {
        (Tells::Fact, "HEARD", format!("the chord on your note, in {key}"))
    } else {
        (Tells::Fact, "HEARD", if held { words.heard_held } else { words.heard }.to_owned())
    };
    // HEARD lingers between syllables. A frozen level cannot confirm
    // voice activity. Keep the usual closed or missing microphone message.
    let mut voice = Row { way: Way::Voice, tells, text: text.into(), line, closed: Some(heard), needed: at.voice_first };
    if let Some(reading) = at.spread.filter(|_| at.voice.is_some()) {
        if at.waiting_for_audio() {
            voice.text = "NO UPDATE".into();
            voice.tells = Tells::Fact;
            voice.closed = Some(false);
        }
        if at.waiting_for_audio() || heard || at.words.to != WordsTo::Calls {
            voice.line = crate::app::stage::spread_cue(reading);
        }
    }
    vec![keys, voice]
}

/// Why a panel is shut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum Shut {
    /// Its switch on the mixer.
    Switch,
    /// Its volume stands at 0, and the mode writes none.
    Down,
    /// It opens with a key, and none is held.
    Key,
    KeyOrVoice,
    Voice,
    /// The mode sounds, and shuts it for a moment.
    Between,
    /// CHIRP opens a panel as its phrase comes to it.
    Sings,
    /// TALKBOX plays fewer panels than there are.
    Panels,
    /// VOICE has RIGHT for the hiss, and shuts the other two under it.
    Hiss,
    UnderHiss,
    /// SING opens the chord with the voice's loudness.
    Louder,
    /// This sound of the voice has nothing for it, in MATCH, ROBOT and VOICE.
    NotWanted,
    /// A stopped sentence holds all three shut until the keys are up.
    Lift,
}

impl Shut {
    /// It as the page prints it after SHUT, for one panel or for all three.
    pub fn says(self, all: bool) -> &'static str {
        match (self, all) {
            (Shut::Switch, _) => "off on the mixer",
            (Shut::Down, _) => "turned down",
            (Shut::Key, true) => "a key opens them",
            (Shut::Key, false) => "a key opens it",
            (Shut::KeyOrVoice, _) => "sing or play a key",
            (Shut::Voice, true) => "your voice opens them",
            (Shut::Voice, false) => "your voice opens it",
            (Shut::Between, _) => "between two sounds",
            (Shut::Sings, true) => "they open as it sings",
            (Shut::Sings, false) => "it opens as it sings",
            (Shut::Panels, _) => "PANELS leaves it out",
            (Shut::Hiss, _) => "an S opens it",
            (Shut::UnderHiss, _) => "while the S sounds",
            (Shut::Louder, _) => "a louder note opens it",
            (Shut::NotWanted, _) => "not in this sound",
            (Shut::Lift, _) => "release the keys",
        }
    }
}

/// Why each panel is shut, from what the page is drawn from at this moment. None for an open one, and
/// for all of them with no synth. The page prints one that has stood a while ([`Player::shut`]).
pub(in crate::app) fn why_shut(at: &Player) -> [Option<Shut>; 3] {
    let open = |s: &super::Sent| s.on && s.volume > 0.0;
    let some_open = at.sent.iter().any(open);
    let held = !at.held.is_empty();
    let heard = at.heard && at.voice.is_some();
    // With no key down these are silent whatever is heard. The others answer a voice by itself.
    let by_key = matches!(at.mode, StageMode::Talkbox | StageMode::Voice);
    std::array::from_fn(|p| {
        let sent = &at.sent[p];
        if !at.linked || open(sent) {
            return None;
        }
        Some(match at.mode {
            _ if !sent.on => Shut::Switch,
            _ if at.rests => Shut::Lift,
            _ if at.analog.is_some() && !heard && !some_open => Shut::Voice,
            _ if at.analog.is_some() && p == 2 => Shut::Hiss,
            _ if at.analog.is_some() => Shut::Between,
            StageMode::Off | StageMode::Vocoder | StageMode::Witness | StageMode::Movement => Shut::Down,
            StageMode::Talkbox if p >= at.set.talkbox_panels => Shut::Panels,
            StageMode::Voice if some_open && p == 2 => Shut::Hiss,
            StageMode::Voice if open(&at.sent[2]) => Shut::UnderHiss,
            StageMode::Sing if some_open && p > 0 => Shut::Louder,
            StageMode::Match | StageMode::Robot | StageMode::Voice if some_open => Shut::NotWanted,
            StageMode::Chirp if held || heard || some_open => Shut::Sings,
            _ if some_open => Shut::Between,
            _ if at.voice_first && !heard => Shut::Voice,
            _ if held || heard && !by_key => Shut::Between,
            _ if weird_voice(at) => Shut::KeyOrVoice,
            _ => Shut::Key,
        })
    })
}

/// The app's own news and refusals in the page's words. What it has none for stands as it is. The whole
/// of each is in the log, and under the pointer.
pub(in crate::app) fn short(text: &str) -> String {
    let Some(rest) = text.strip_prefix("Stage switch") else {
        return match text {
            "PANIC sent; waiting for the MIDI worker to confirm" => "PANIC requested".into(),
            _ if text.starts_with("PANIC: all notes off went") => "PANIC sent to synth".into(),
            _ if text.starts_with("PANIC confirmed late: all notes off went") => "PANIC confirmed late".into(),
            _ if text.starts_with("PANIC: no synth") => "PANIC, with no synth connected".into(),
            _ => match text.split_once(NO_MIC) {
                // What the system said comes first: there is not room for all of it.
                Some((_, why)) => match why.strip_prefix("the microphone did not open (").and_then(|rest| rest.split_once("). ")) {
                    Some((said, next)) => format!("NO MICROPHONE: {said}. {next}"),
                    None => format!("NO MICROPHONE: {why}"),
                },
                None => text.into(),
            },
        };
    };
    if let Some(selection) = rest.strip_prefix(" off: ") {
        return selection.into();
    }
    let rest = rest.trim_start_matches(": ");
    let mode = |end: usize| rest[..end].to_uppercase();
    if rest.ends_with(" running") {
        // The title says it.
        return String::new();
    }
    if let Some(end) = rest.find(" waits for the synth, which went away") {
        return format!("{} starts again when the synth is back", mode(end));
    }
    if let Some(end) = rest.find(" waits for the synth") {
        return format!("{} starts when the synth is on", mode(end));
    }
    if let Some(name) = rest.strip_suffix(PANICKED) {
        return format!("PANIC stopped {}", name.to_uppercase());
    }
    if let Some((end, input)) = [("the mic input stopped", "the microphone closed"), ("the synth input stopped", "the synth's audio input closed")]
        .into_iter()
        .find_map(|(long, says)| rest.contains(long).then(|| rest.find(" stopped: ")).flatten().map(|end| (end, says)))
    {
        return format!("{} stopped: {input}", mode(end));
    }
    if rest.contains(ps3300_core::performance::CALL_OPENED) {
        // The way on is said after it, and from here it begins with the button that leaves Stage.
        return rest.replacen("the policy stopped: ", "", 1).replacen("open Start here", "leave Stage and open Start here", 1);
    }
    rest.into()
}
