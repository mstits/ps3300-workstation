//! The file capture_last writes for its `send_log` field: part of the MIDI worker's send log
//! ([`ps3300_midi::send_log`]) as JSON, one row a message and one a wake that took timed controls
//! or lost a value, with a summary the tool's answer repeats. `scripts/measure/send_log.py` reads
//! it beside the .mid file that played.
//!
//! Every time is in ms on the log's own clock, which starts with the engine; `clock` gives that
//! clock and the Unix clock at two moments. `playback` names the last piece played, null when none
//! has, and `playback_start` gives its kind, its length and the start that `since_start_ms` and
//! `last_due_ms` count from. `pot_law` says how the TEMPERAMENT pots leave: "table", inside 41h
//! dumps, or "cc".
//!
//! The file lies beside the take, as `<name>_sends.json` for `<name>.wav` ([`path_beside`]), and
//! goes with it when the disk sweep removes the take ([`crate::retention`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use ps3300_core::save_jail::write_replacing;
use ps3300_midi::Engine;
use ps3300_midi::WireLayout;
use ps3300_midi::send_log::{Lost, Message, Outcome, SendLog, Since, Wake, Window};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What `format` reads in every file; the number moves when a column changes its meaning.
pub const FORMAT: &str = "ps3300 send log 2";
/// What a take's send log is called after the take's own name.
pub(crate) const SUFFIX: &str = "_sends.json";
/// How long a call for the last playback waits for one just started. The worker takes it up at its
/// next 10 ms grid tick, or once a program change's spacing has passed.
const TAKE_UP_WAIT: Duration = Duration::from_millis(500);
/// The longest `last_s`. The log itself reaches back 74.9 s at the CC budget, further when the
/// worker sends less.
pub const MAX_LAST_S: f64 = 3600.0;

/// Which part of the send log to write.
#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendLogAsk {
    /// Seconds back from now, over 0 and at most 3600. Left out: from the start of the last MIDI file or trajectory played.
    #[serde(default)]
    pub last_s: Option<f64>,
}

impl SendLogAsk {
    pub(crate) fn since(&self) -> Result<Since, String> {
        match self.last_s {
            None => Ok(Since::LastPlayback),
            Some(s) if s > 0.0 && s <= MAX_LAST_S => Ok(Since::Ago(Duration::from_secs_f64(s))),
            Some(s) => Err(format!("send_log.last_s {s} is not over 0 and at most {MAX_LAST_S}")),
        }
    }
}

const MESSAGE_COLUMNS: [&str; 8] = ["number", "at_ms", "since_start_ms", "took_ms", "kind", "bytes", "length", "outcome"];
/// Bytes are hex pairs, null for a SysEx.
#[derive(Serialize)]
struct MessageRow(u64, f64, Option<f64>, f64, String, Option<String>, u32, &'static str);

/// `last_due_ms` is null for a wake that took no control.
const WAKE_COLUMNS: [&str; 13] = [
    "at_ms",
    "since_start_ms",
    "late_ms",
    "grid_tick",
    "controls",
    "ccs",
    "replaced",
    "cancelled",
    "staged_replaced",
    "staged_cancelled",
    "staged_dropped",
    "last_due_ms",
    "staged_untimed",
];
#[derive(Serialize)]
struct WakeRow(f64, Option<f64>, f64, bool, u32, u32, u32, u32, u32, u32, u32, Option<f64>, u32);

#[derive(Serialize)]
struct File {
    format: &'static str,
    #[serde(flatten)]
    summary: Value,
    message_columns: [&'static str; 8],
    messages: Vec<MessageRow>,
    wake_columns: [&'static str; 13],
    wakes: Vec<WakeRow>,
}

/// Milliseconds to the microsecond.
fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

/// From `start` to `at`, negative before it.
fn ms_since(start: Duration, at: Duration) -> f64 {
    if at >= start { ms(at - start) } else { -ms(start - at) }
}

/// This describes the exact samples passed to the mono WAV writer. It
/// detects accidental mismatches, including a log left over after a new
/// capture failed. It cannot establish that the input is wired correctly.
#[derive(Clone, Copy, Serialize)]
pub(crate) struct SingleWav {
    pub input: &'static str,
    pub live: bool,
    pub sample_rate: u32,
    pub frames: usize,
    pub crc32_f32_le: u32,
}

/// The ring read happens before WAV encoding, spectrogram rendering, and collecting the log.
/// A single rewind copies a prefix ending at a cursor selected during this interval. For two
/// inputs, the hub aligns both to a shared earlier cut, so neither newest cursor identifies it.
#[derive(Clone, Copy)]
pub(crate) struct AudioRewind {
    pub before: Instant,
    pub after: Instant,
    pub end_estimates: Option<(Instant, Instant)>,
    pub single_wav: Option<SingleWav>,
}

impl AudioRewind {
    fn on_log_clock(self, log: &SendLog) -> Value {
        let zero = log.instant(Duration::ZERO);
        // The audio hub can predate the engine. Preserve negative times in that case.
        let at = |t: Instant| if t < zero { -ms(zero - t) } else { ms(t - zero) };
        let mut value = json!({
            "read_before_ms": at(self.before),
            "read_after_ms": at(self.after),
            "estimated_end_ms": self.end_estimates.map(|(a, b)| [at(a), at(b)]),
            "meaning": "Read times bracket the host copy on the MIDI log clock. End estimates sample the hub's newest audio cursor before and after the copy. Clock error and input latency are unknown. Neither the log window nor the read times give the WAV boundaries."
        });
        if let Some(single) = self.single_wav {
            value["single_wav"] = json!(single);
        }
        value
    }
}

fn counts(messages: &[Message], outcome: Outcome) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for m in messages.iter().filter(|m| m.outcome == outcome) {
        *out.entry(m.kind()).or_insert(0) += 1;
    }
    out
}

/// The intervals between delivered messages, including legacy demo entries. Report the count,
/// median, 95th percentile and longest interval with its start. Null with fewer than two messages.
fn gaps(messages: &[Message], start: Option<Duration>) -> Value {
    let sent: Vec<Duration> = messages.iter().filter(|m| matches!(m.outcome, Outcome::Accepted | Outcome::Demo)).map(|m| m.at).collect();
    let mut gaps: Vec<(Duration, Duration)> = sent.windows(2).map(|w| (w[1].saturating_sub(w[0]), w[0])).collect();
    gaps.sort();
    let Some(&(longest, after)) = gaps.last() else { return Value::Null };
    let at = |share: usize| ms(gaps[(gaps.len() - 1) * share / 100].0);
    json!({
        "count": gaps.len(),
        "median_ms": at(50),
        "p95_ms": at(95),
        "longest_ms": ms(longest),
        "longest_from_ms": ms(after),
        "longest_from_since_start_ms": start.map(|s| ms_since(s, after)),
    })
}

fn timed(wakes: &[Wake]) -> Value {
    let sum = |f: fn(&Wake) -> u32| wakes.iter().map(|w| u64::from(f(w))).sum::<u64>();
    json!({
        "wakes": wakes.iter().filter(|w| w.controls > 0).count(),
        "wakes_with_two_or_more": wakes.iter().filter(|w| w.controls > 1).count(),
        "controls": sum(|w| w.controls),
        "ccs": sum(|w| w.ccs),
        "replaced": sum(|w| w.replaced),
        "cancelled": sum(|w| w.cancelled),
        "staged_replaced": sum(|w| w.staged_replaced),
        "staged_cancelled": sum(|w| w.staged_cancelled),
        "staged_dropped": sum(|w| w.staged_dropped),
        "staged_untimed": sum(|w| w.staged_untimed),
        "merged": sum(Wake::merged),
        "worst_late_ms": wakes.iter().map(|w| w.late).max().map(ms),
    })
}

fn lost(l: Lost) -> Value {
    json!({ "entries": l.entries, "exact": l.exact })
}

/// What the tool's answer and the head of the file both say of `w`.
fn summary(w: &Window, layout: &WireLayout, pots_by_dump: bool) -> Value {
    let start = w.playback.as_ref().map(|p| p.started);
    let unix_ms = |log: Duration| ms((w.anchors[1].unix + log).saturating_sub(w.anchors[1].log));
    json!({
        "window": { "from_ms": ms(w.from), "to_ms": ms(w.to) },
        "clock": { "anchors": w.anchors.map(|a| json!({ "log_ms": ms(a.log), "unix_ms": ms(a.unix) })) },
        "pot_law": if pots_by_dump { "table" } else { "cc" },
        "playback": w.playback.as_ref().map(|p| &p.name),
        "playback_start": w.playback.as_ref().map(|p| json!({
            "kind": p.kind.name(),
            "started_ms": ms(p.started),
            "started_unix_ms": unix_ms(p.started),
            "length_ms": ms(p.length),
        })),
        "global_channel": layout.global_channel + 1,
        "multi_channel": layout.multi_channel,
        "sent": counts(&w.messages, Outcome::Accepted),
        "refused": counts(&w.messages, Outcome::Refused),
        "no_port": counts(&w.messages, Outcome::NoPort),
        "demo": counts(&w.messages, Outcome::Demo),
        "gaps": gaps(&w.messages, start),
        "timed_controls": timed(&w.wakes),
        "messages_lost": lost(w.messages_lost),
        "wakes_lost": lost(w.wakes_lost),
    })
}

fn file(w: &Window, summary: Value) -> File {
    let start = w.playback.as_ref().map(|p| p.started);
    let since = |at: Duration| start.map(|s| ms_since(s, at));
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
    File {
        format: FORMAT,
        summary,
        message_columns: MESSAGE_COLUMNS,
        messages: w
            .messages
            .iter()
            .map(|m| MessageRow(m.number, ms(m.at), since(m.at), ms(m.took), m.kind(), m.bytes().map(hex), m.len, m.outcome.name()))
            .collect(),
        wake_columns: WAKE_COLUMNS,
        wakes: w
            .wakes
            .iter()
            .map(|w| {
                WakeRow(
                    ms(w.at),
                    since(w.at),
                    ms(w.late),
                    w.grid,
                    w.controls,
                    w.ccs,
                    w.replaced,
                    w.cancelled,
                    w.staged_replaced,
                    w.staged_cancelled,
                    w.staged_dropped,
                    w.last_due.and_then(since),
                    w.staged_untimed,
                )
            })
            .collect(),
    }
}

/// The path of the log that goes with the take at `save_wav`, as the caller gave it: `<name>.wav`
/// has `<name>_sends.json` in the same folder.
pub(crate) fn path_beside(save_wav: &str) -> String {
    let stem = match save_wav.trim().rsplit_once('.') {
        Some((stem, ext)) if !ext.contains(['/', '\\']) => stem,
        _ => save_wav.trim(),
    };
    format!("{stem}{SUFFIX}")
}

/// Wait for a playback just started to be taken up, so the last playback is not the one before it.
fn wait_for_take_up(log: &SendLog) -> Result<(), String> {
    let by = Instant::now() + TAKE_UP_WAIT;
    while log.playback_waits() {
        if Instant::now() >= by {
            return Err(format!(
                "the last playback asked for has not begun on the MIDI worker after {} ms, so the log's last playback is the one \
                 before it; call again, or give send_log.last_s",
                TAKE_UP_WAIT.as_millis()
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

/// Write the part of `engine`'s send log asked for at `path` and return the answer: the summary
/// with the file's path. Blocking: it can wait [`TAKE_UP_WAIT`], copies the log out and writes a
/// file.
pub(crate) fn write(engine: &Engine, since: Since, path: &Path, rewind: Option<AudioRewind>) -> Result<Value, String> {
    let log = engine.send_log();
    if matches!(since, Since::LastPlayback) {
        wait_for_take_up(log)?;
    }
    let w = log.window(since).ok_or("no MIDI file or trajectory has played since the app started, so there is no playback to log from; give send_log.last_s")?;
    let mut summary = summary(&w, &engine.status().layout, engine.pot_law().table());
    if let Some(rewind) = rewind {
        summary["audio_rewind"] = rewind.on_log_clock(log);
    }
    let bytes = serde_json::to_vec(&file(&w, summary.clone())).map_err(|e| e.to_string())?;
    write_replacing(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    summary["path"] = json!(path.display().to_string());
    summary["messages"] = json!(w.messages.len());
    Ok(summary)
}
