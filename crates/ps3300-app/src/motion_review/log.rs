//! Validate a timestamped, untrimmed WAV and its single-trajectory send log.
//! A v2 log names the playback, but does not identify the source WAV or section.
use serde_json::{Value, json};
use std::path::Path;

const BAD_CLOCK: &str = "The send log has missing or inconsistent times.";
const BAD_WIRE: &str = "The send log needs a complete sequence of accepted panel notes and controls.";
const BAD_PAIR: &str = "Choose the original timestamped WAV with its matching send log.";

fn ms(v: &Value) -> Result<f64, String> {
    v.as_f64()
        .filter(|t| t.is_finite() && *t >= 0.)
        .ok_or_else(|| BAD_CLOCK.into())
}

// evolution::build_timed holds for one step per detail frame or one per pair
// in the slower modes. There are 400 ms before the hold and 600 ms after.
fn duration(j: &Value, n: usize) -> Result<f64, String> {
    let name = j["playback"].as_str().unwrap_or_default();
    let name = name.strip_suffix(" · my synth").unwrap_or(name);
    let name = name.strip_suffix(" · auto").unwrap_or(name);
    if !(24..=160).contains(&n) || j["playback_start"]["kind"] != "trajectory" {
        return Err("Choose a saved WAV comparison and a 600 to 4000 ms reference.".into());
    }
    let hold = match name {
        "WAV fast detail" => n * 25,
        "WAV motion" | "WAV fixed tone" => n.div_ceil(2) * 50,
        _ => return Err("Choose a saved WAV comparison with its original playback name.".into()),
    };
    let length = 1000. + hold as f64;
    if ms(&j["playback_start"]["length_ms"])? != length {
        return Err("The logged playback length differs from this reference section.".into());
    }
    Ok(length)
}

// LastPlayback logs expose the host clock both at startup and when the log was
// read. As in send_log_file::summary, use the latter for the Unix conversion.
fn clock(path: &Path, j: &Value, start: f64, length: f64, wav_ms: f64) -> Result<(f64, u64), String> {
    let stamp = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit_once('-'))
        .and_then(|(_, tail)| tail.parse::<u64>().ok())
        .filter(|&t| t >= 1_000_000_000_000_000_000);
    let anchors = j["clock"]["anchors"]
        .as_array()
        .filter(|a| a.len() == 2)
        .ok_or(BAD_CLOCK)?;
    let to = ms(&j["window"]["to_ms"])?;
    let unix = ms(&anchors[1]["unix_ms"])?;
    let started_unix = ms(&j["playback_start"]["started_unix_ms"])?;
    let rewind = &j["audio_rewind"];
    let before = ms(&rewind["read_before_ms"])?;
    let after = ms(&rewind["read_after_ms"])?;
    let ends = rewind["estimated_end_ms"]
        .as_array()
        .filter(|a| a.len() == 2)
        .ok_or(BAD_CLOCK)?;
    let (end, latest) = (ms(&ends[0])?, ms(&ends[1])?);
    // Require the original capture timestamp and cursor estimates to agree
    // with the host read to within one 25 ms observation. The two clocks
    // cannot establish the input latency or authenticate the audio samples.
    // New logs carry the sample check verified by take() before this call.
    // Only older recordings rely on their original timestamped filenames.
    if rewind.get("single_wav").is_none()
        && (unix - (to - before) - stamp.ok_or(BAD_PAIR)? as f64 / 1e6).abs() > 25.
    {
        return Err(BAD_PAIR.into());
    }
    if ms(&anchors[0]["log_ms"])? != 0.
        || ms(&anchors[0]["unix_ms"])? > started_unix
        || ms(&anchors[1]["log_ms"])? != to
        || ms(&j["window"]["from_ms"])? != start
        || (unix - (to - start) - started_unix).abs() > 0.005
        || before > after
        || after > to
        || end > latest
        || latest - end > 25.
        || (before - end).abs() > 25.
        || (after - latest).abs() > 25.
        || start + length > end
        || latest - start > wav_ms
    {
        return Err(BAD_CLOCK.into());
    }
    // Reusing the log under a slightly different filename still identifies
    // the same playback. The log has microsecond precision.
    Ok((end, (started_unix * 1000.).round() as u64))
}

/// Decode one message row's three bytes. The caller checks kind and outcome.
pub(crate) fn wire_bytes(row: &Value) -> Option<[u8; 3]> {
    let mut text = row[5].as_str()?.split(' ');
    let mut bytes = [0; 3];
    for b in &mut bytes {
        let s = text.next()?;
        if s.len() != 2 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        *b = u8::from_str_radix(s, 16).ok()?;
    }
    (text.next().is_none() && bytes[1] < 128 && bytes[2] < 128).then_some(bytes)
}

fn notes(j: &Value, start: f64, length: f64, end: f64) -> Result<(f64, [u8; 3]), String> {
    let rows = j["messages"].as_array().filter(|r| r.len() > 6).ok_or(BAD_WIRE)?;
    let global = j["global_channel"]
        .as_u64()
        .filter(|c| (1..=16).contains(c))
        .ok_or(BAD_WIRE)?;
    let first = rows[0][0].as_u64().ok_or(BAD_WIRE)?;
    let mut previous = start;
    let mut finished = start;
    let mut keys = [0; 3];
    let mut released = [false; 3];
    let mut on = None;
    for (i, row) in rows.iter().enumerate() {
        let at = ms(&row[1])?;
        let elapsed = ms(&row[2])?;
        if row.as_array().is_none_or(|r| r.len() != 8)
            || row[7] != "accepted"
            || row[6] != 3
            || row[0].as_u64().ok_or(BAD_WIRE)? != first.checked_add(i as u64).ok_or(BAD_WIRE)?
            || at < previous
            || at > end
            || (at - start - elapsed).abs() > 0.002
            || at + 0.002 < finished
        {
            return Err(BAD_WIRE.into());
        }
        previous = at;
        // Each port handoff finishes before the next begins. Each time in
        // send_log_file::ms is rounded independently to a microsecond.
        finished = at + ms(&row[3])?;
        if finished > end + 0.002 {
            return Err(BAD_WIRE.into());
        }
        let [status, key, value] = wire_bytes(row).ok_or(BAD_WIRE)?;
        let channel = usize::from(status & 15);
        if status & 0xf0 == 0xb0 && row[4] == "cc" {
            // evolution::build_timed changes only mixer levels on Global
            // and the filter, envelope and resonator controls on panels.
            match key {
                22..=24 if channel + 1 == global as usize => continue,
                39 | 40 | 42 | 45 | 47 | 48 | 50..=53 | 93 | 94 if channel < 3 => continue,
                _ => return Err(BAD_WIRE.into()),
            }
        }
        if channel >= 3 || !(48..=96).contains(&key) {
            return Err(BAD_WIRE.into());
        }
        // Allow rounding to a microsecond and at most one 10 ms worker tick
        // of lateness. A different note window would shift the comparison.
        let due = match (status & 0xf0, row[4].as_str(), value) {
            (0x90, Some("note_on"), 48) if keys[channel] == 0 => {
                keys[channel] = key;
                on.get_or_insert(at);
                400.
            }
            (0x80, Some("note_off"), 0) if keys[channel] == key && !released[channel] => {
                released[channel] = true;
                length - 600.
            }
            _ => return Err(BAD_WIRE.into()),
        };
        if !(-0.002..=10.).contains(&(elapsed - due)) {
            return Err("A panel note falls outside the expected hold for this section.".into());
        }
    }
    if !released.iter().all(|&v| v)
        || j["gaps"]["count"] != rows.len() - 1
        || j["sent"] != json!({"cc":rows.len()-6,"note_on":3,"note_off":3})
    {
        return Err(BAD_WIRE.into());
    }
    Ok((on.ok_or(BAD_WIRE)?, keys))
}

pub(super) fn check(
    path: &Path,
    j: &Value,
    frames: usize,
    rate: u32,
    reference_frames: usize,
) -> Result<(f64, f64, [u8; 3], u64), String> {
    if !(16_000..=192_000).contains(&rate)
        || frames > rate as usize * ps3300_audio::hub::REWIND_SECONDS as usize
        || j["format"] != "ps3300 send log 2"
        || j["multi_channel"] != true
        || j["message_columns"]
            != json!([
                "number",
                "at_ms",
                "since_start_ms",
                "took_ms",
                "kind",
                "bytes",
                "length",
                "outcome"
            ])
        || ["refused", "demo", "no_port"].iter().any(|&k| j[k] != json!({}))
        || ["messages_lost", "wakes_lost"]
            .iter()
            .any(|&k| j[k] != json!({"entries":0,"exact":true}))
        || j["wakes"] != json!([])
    {
        return Err(BAD_WIRE.into());
    }
    let start = ms(&j["playback_start"]["started_ms"])?;
    let length = duration(j, reference_frames)?;
    let (end, id) = clock(path, j, start, length, frames as f64 * 1000. / f64::from(rate))?;
    let (on, keys) = notes(j, start, length, end)?;
    Ok((end, on, keys, id))
}

#[cfg(test)]
pub(crate) fn fixture(id: u64, reference_frames: usize) -> Value {
    let hold = (reference_frames * 25) as f64;
    let end = 2000. + hold;
    let unix = id as f64 / 1e6;
    let mut rows = vec![];
    let mut send = |at: f64, kind: &str, bytes: &str| {
        rows.push(json!([
            rows.len() + 1,
            at,
            at - 1000.,
            0.,
            kind,
            bytes,
            3,
            "accepted"
        ]));
    };
    send(1010., "cc", "B0 16 3D");
    for bytes in ["90 30 30", "91 30 30", "92 48 30"] {
        send(1400., "note_on", bytes);
    }
    for bytes in ["80 30 00", "81 30 00", "82 48 00"] {
        send(1400. + hold, "note_off", bytes);
    }
    send(end, "cc", "B0 16 3E");
    json!({
        "format":"ps3300 send log 2", "multi_channel":true, "global_channel":1,
        "playback":"WAV fast detail",
        "playback_start":{"kind":"trajectory","length_ms":1000.+hold,"started_ms":1000.,"started_unix_ms":unix-end+1000.},
        "clock":{"anchors":[{"log_ms":0.,"unix_ms":unix-end},{"log_ms":end+8.,"unix_ms":unix+8.}]},
        "window":{"from_ms":1000.,"to_ms":end+8.},
        "audio_rewind":{"estimated_end_ms":[end,end],"read_before_ms":end+1.,"read_after_ms":end+2.},
        "message_columns":["number","at_ms","since_start_ms","took_ms","kind","bytes","length","outcome"],
        "messages":rows, "sent":{"cc":2,"note_on":3,"note_off":3},"gaps":{"count":7},
        "messages_lost":{"exact":true,"entries":0},"wakes_lost":{"exact":true,"entries":0},
        "wakes":[],"refused":{},"no_port":{},"demo":{}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: u64 = 1_700_000_000_000_000_000;

    fn valid(j: &Value) -> bool {
        check(Path::new(&format!("take-{ID}.wav")), j, 124800, 48000, 40).is_ok()
    }

    #[test]
    fn timestamp_and_full_playback_must_match_the_wav() {
        let j = fixture(ID, 40);
        let path = Path::new("take-1700000000000000000.wav");
        assert_eq!(
            check(path, &j, 124800, 48000, 40).unwrap(),
            (3000., 1400., [48, 48, 72], (ID - 2_000_000_000) / 1000)
        );
        assert!(!valid(&fixture(ID + 6_000_000_000, 40)));
        assert!(!valid(&fixture(ID, 41)));
        assert!(check(path, &j, 90000, 48000, 40).is_err());
        assert!(check(Path::new("untimed.wav"), &j, 124800, 48000, 40).is_err());
    }

    #[test]
    fn every_panel_needs_one_accepted_matching_pair() {
        for (i, field, bad) in [
            (3, 7, json!("refused")),
            (5, 5, json!("81 31 00")),
            (1, 5, json!("91 30 30")),
            (2, 5, json!("91 30 00")),
            (4, 5, json!("80 30 30")),
            (3, 5, json!("92 61 30")),
            (1, 5, json!("90 -- 30")),
            (0, 5, json!("90 30 30")),
            (2, 0, json!(8)),
            (4, 1, json!(2390.)),
            (0, 7, json!("no_port")),
            (3, 6, json!(4)),
        ] {
            let mut j = fixture(ID, 40);
            j["messages"][i][field] = bad.clone();
            assert!(!valid(&j), "{i} {field} {bad}");
        }
        let mut j = fixture(ID, 40);
        j["messages"].as_array_mut().unwrap().remove(5);
        assert!(!valid(&j));
    }

    #[test]
    fn sequential_handoffs_and_return_controls_must_fit_the_capture() {
        let mut j = fixture(ID, 40);
        j["messages"][1][3] = json!(100.);
        assert!(!valid(&j), "this handoff overlaps the next note");
        let mut j = fixture(ID, 40);
        j["messages"][0][5] = json!("B2 16 40");
        assert!(!valid(&j), "mixer CC on the wrong Global channel");
        let mut j = fixture(ID, 40);
        j["messages"][0][5] = json!("B0 00 40");
        assert!(!valid(&j), "bank select during the comparison");
        let mut j = fixture(ID, 40);
        for i in 4..=6 {
            j["messages"][i][1] = json!(2425.);
            j["messages"][i][2] = json!(1425.);
        }
        assert!(!valid(&j), "all three releases slipped a frame");
    }

    #[test]
    fn refuse_incomplete_or_inconsistent_evidence() {
        for (field, bad) in [
            ("multi_channel", json!(false)),
            ("format", json!("ps3300 send log 1")),
            ("playback", json!("WAV filter LEFT")),
            ("sent", json!({"note_on":3,"note_off":3})),
            ("refused", json!({"cc":1})),
            ("demo", json!({"cc":1})),
            ("no_port", json!({"note_on":1})),
            ("messages_lost", json!({"exact":true,"entries":1})),
            ("wakes_lost", Value::Null),
            ("message_columns", json!([])),
            ("clock", Value::Null),
            ("window", Value::Null),
        ] {
            let mut j = fixture(ID, 40);
            j[field] = bad;
            assert!(!valid(&j), "{field}");
        }
        let mut j = fixture(ID, 40);
        j["audio_rewind"]["estimated_end_ms"][1] = json!(2900.);
        assert!(!valid(&j));
    }
}
