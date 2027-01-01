//! One breath: the breath that comes with the app, and what to play to hear a tap woven with it.
//! Both sounds are made here. Nothing is recorded and nothing is sent to a synth.
//!   cargo run -p ps3300-core --example one_breath -- breath FILE
//! fits the breath on RIGHT alone and writes the phrase file `ps3300_core::weave` holds. Written
//! today, the file has the same frames and differs from that one in two places: LEFT's release is 1.0 and not
//! 0.743, and `keyed.rings` is there.
//!   cargo run -p ps3300-core --example one_breath -- takes FOLDER
//! writes the two sounds as WAVs (refs), the phrase files (phrases), what a policy's run sends while a key
//! is held as MIDI files with the patch to lay first (takes), and the errors the fits' measure predicts.
//! LEFT, CENTER and RIGHT are on MIDI channels 1, 2 and 3 and the mixer's volumes on 1.
use std::{error::Error, fs, path::Path};

use ps3300_core::hardware::CcTarget;
use ps3300_core::phrase::{Hold, PhraseFile, Store};
use ps3300_core::play_sound::{self, Kind};
use ps3300_core::policy::{Files, Policy, PolicyInputs, Runner};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::smf::{self, TrackOut};
use ps3300_core::weave;
use serde_json::{Value, json};

#[path = "../src/weave/made.rs"]
mod made;

/// Ticks of 10 ms before the key goes down.
const READY: u64 = 20;
/// How long the key stays down, ticks.
const HELD: u64 = 250;
/// At this tempo a tick of the file is 1 ms.
const TEMPO_US: u32 = 960_000;

/// The first frame in which RIGHT sounds: the recording's first that the fit heard.
fn sounds_from(file: &PhraseFile) -> usize {
    file.frames.right.volume.iter().position(|v| *v > 0).unwrap_or(0)
}

/// The made breath on RIGHT. A key goes round the whole of it, which the fit cannot know: it looks for
/// the steadiest stretch.
fn fitted_breath() -> Result<PhraseFile, Box<dyn Error>> {
    let fitted = play_sound::fit(&made::breath(), made::RATE, [true, true, false])?;
    let mut way = fitted.ways.into_iter().find(|w| w.kind == Kind::Breathed).ok_or("the breath is no noise")?;
    let n = way.file.frames.class.len();
    let round = (made::BREATH_S * 100.0).round() as usize;
    let from = sounds_from(&way.file) + ((made::BEFORE_S - fitted.heard.from_s) * 100.0).round() as usize;
    way.file.keyed.hold = Some(Hold { from, to: from + round, release_from: from + round });
    way.file.says = "A breath that goes in and out while the key is down".into();
    way.file.made_by = "crates/ps3300-core/examples/one_breath.rs, from the noise drawn in crates/ps3300-core/src/weave/made.rs".into();
    eprintln!("breath: {n} frames, round from {from}, predicted {:?}", way.error);
    Ok(way.file)
}

/// 32-bit float, mono.
fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend(b"RIFF");
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(3u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((4 * rate).to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

/// What the run of `policy` sends while `key` is held for `held` ticks, to its end.
fn take(folder: &Path, tag: &str, store: &Store, policy: Value, key: u8, held: u64) -> Result<f64, Box<dyn Error>> {
    let policy = Policy::from_json_with_files(&policy, Files { phrases: Some(store), ..Default::default() })?;
    let setup = policy.spec().setup.clone().unwrap_or_default();
    let mut synth = SemanticPatch::from_hardware(&Default::default()).applied(&setup).to_hardware(Default::default());
    let mut runner = Runner::new(policy);
    let mut tracks: [TrackOut; 3] = std::array::from_fn(|_| TrackOut::default());
    let (mut most, mut step) = (0, 0);
    // To the end of the sound: a second after the lift nothing has moved for a while.
    while step <= READY + held + 100 {
        let ms = step * 10;
        let down = (READY..READY + held).contains(&step);
        let inputs = PolicyInputs { keys: if down { vec![key] } else { Vec::new() }, time_s: ms as f64 / 1000.0, ..Default::default() };
        let writes = runner.tick(inputs.time_s, &inputs, &synth);
        for w in &writes {
            synth.set(w.target, w.cc, w.value);
            let channel = if let CcTarget::Panel(p) = w.target { p } else { 0 };
            tracks[usize::from(channel)].events.push((ms, [0xB0 | channel, w.cc, w.value]));
        }
        most = most.max(writes.len());
        // The key sounds LEFT by itself. The run plays CENTER and RIGHT.
        if step == READY {
            tracks[0].events.push((ms, [0x90, key, 100]));
        } else if step == READY + held {
            tracks[0].events.push((ms, [0x80, key, 0]));
        }
        for n in runner.take_notes() {
            let status = if n.velocity > 0 { 0x90 } else { 0x80 };
            tracks[usize::from(n.panel)].events.push((ms, [status | n.panel, n.note, n.velocity]));
        }
        step += 1;
    }
    if !runner.sounding().is_empty() {
        return Err(format!("{tag}: {:?} still sounds at the end", runner.sounding()).into());
    }
    let bytes = smf::write_format_1(tag, TEMPO_US, &tracks);
    let seconds = smf::parse(&bytes).map_err(|e| e.to_string())?.duration_s();
    fs::write(folder.join(format!("{tag}.mid")), bytes)?;
    fs::write(folder.join(format!("{tag}.json")), serde_json::to_string_pretty(&setup)?)?;
    eprintln!("{tag}: {seconds:.2} s, at most {most} controls in a tick");
    Ok(seconds)
}

fn takes(folder: &Path) -> Result<(), Box<dyn Error>> {
    let [refs, phrases, takes] = ["refs", "phrases", "takes"].map(|d| folder.join(d));
    for dir in [&refs, &takes] {
        fs::create_dir_all(dir)?;
    }
    let (glass, breath) = (made::glass(), made::breath());
    fs::write(refs.join("glass.wav"), wav(&glass, made::RATE as u32))?;
    fs::write(refs.join("breath.wav"), wav(&breath, made::RATE as u32))?;

    let struck = play_sound::fit_one(&glass, made::RATE, [false; 3], Kind::Struck)?.file;
    let texture = weave::breath();
    let woven = weave::weave(&struck, &texture)?;
    let store = Store::new(phrases);
    for (name, file) in [("Glass struck", &struck), ("Breath alone", &texture), ("Glass woven", &woven)] {
        store.save_new(name, file)?;
    }

    // The first 50 ms against the tap, and one round of the hold against the breath.
    let near = |sound: &[f32], frames: std::ops::Range<usize>, file: &PhraseFile, at: usize| play_sound::predicted_apart(sound, made::RATE, frames, file, at);
    let round = |file: &PhraseFile| file.keyed.hold.map_or(0, |h| h.from);
    let starts = round(&texture) - sounds_from(&texture);
    let whole = starts..starts + (made::BREATH_S * 100.0) as usize;
    eprintln!("first 50 ms against the tap: struck {:.2} dB, woven {:.2}", near(&glass, 0..5, &struck, 2)?, near(&glass, 0..5, &woven, 2)?);
    eprintln!("one round against the breath: breathed {:.2} dB, woven {:.2}", near(&breath, whole.clone(), &texture, round(&texture))?, near(&breath, whole, &woven, round(&woven))?);
    // The stretch a take of 2.5 s holds, clear of the strike: 0.5 to 2.4 s after the first sound.
    let clear = |file: &PhraseFile| near(&breath, 50..240, file, sounds_from(file) + 50);
    eprintln!("0.5 to 2.4 s in, against the breath: breathed {:.2} dB, woven {:.2}", clear(&texture)?, clear(&woven)?);
    let stands = |panel: &[u8]| panel[round(&woven)];
    eprintln!("in the hold LEFT stands at volume {}, CENTER at {}; the strike has settled at frame {}", stands(&woven.frames.left.volume), stands(&woven.frames.center.volume), woven.keyed.settles_at);

    let play = |phrase: &str, hum: bool| {
        let mut policy = json!({ "name": phrase, "phrase": { "name": phrase } });
        if hum {
            policy["gesture"] = json!({ "expression": "Rising hum", "lanes": ["pitch"] });
        }
        policy
    };
    let home = woven.key;
    let list = [
        ("glass-struck", play("Glass struck", false), struck.key, 10),
        ("breath-alone", play("Breath alone", false), texture.key, HELD),
        ("glass-woven", play("Glass woven", false), home, HELD),
        // The first thing most people do.
        ("glass-woven-tapped", play("Glass woven", false), home, 10),
        ("glass-woven-hum", play("Glass woven", true), home, HELD),
        ("glass-woven-hum", play("Glass woven", true), home + 5, HELD),
        ("glass-woven-hum", play("Glass woven", true), home - 7, HELD),
    ];
    let mut items = Vec::new();
    let mut seconds = 0.0;
    for (tag, policy, key, held) in list {
        let tag = format!("{tag}-{key}");
        seconds += take(&takes, &tag, &store, policy, key, held)?;
        items.push(json!({ "name": tag, "midi": takes.join(format!("{tag}.mid")), "patch": takes.join(format!("{tag}.json")) }));
    }
    fs::write(folder.join("items.json"), serde_json::to_string_pretty(&items)?)?;
    eprintln!("{seconds:.1} s in {} takes", items.len());
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["breath", file] => Ok(fs::write(file, serde_json::to_string(&fitted_breath()?)?)?),
        ["takes", folder] => takes(Path::new(folder)),
        _ => Err("give breath FILE or takes FOLDER".into()),
    }
}
