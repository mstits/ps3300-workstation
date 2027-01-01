//! The Pulse page's keys, START and STOP and the tuning character, and what it shows of a pulse
//! that is held. The run is hold_beating_drone's own (`Ps3300McpServer::start_window_pulse`): this
//! draws what the run publishes and says what a key asks for.
use eframe::egui::{Color32, FontId, Rect, Role, Sense, WidgetInfo};
use ps3300_core::drift;
use ps3300_core::tuning_character::TuningCharacter;
use ps3300_mcp::beat_tools::PulseNow;
use ps3300_mcp::tuning_character_tools::{CharacterNow, DEFAULT_SPREAD_SEED};

use super::{AMBER, Lay, PANELS, Page, SILK};

/// What a key on the page asks of the app.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::app) enum Ask {
    Start,
    Stop,
    Character(TuningCharacter),
}

/// How much SPREAD adds at most, cents, in the order its amount key walks them.
const AMOUNTS: [f32; 4] = [3.0, 6.0, 12.0, 24.0];
pub(super) const FIRST_AMOUNT: f32 = AMOUNTS[1];

/// An ivory key over `at` (left, top, right, bottom), its legend on it.
pub(super) fn key(p: &Page<'_>, at: [f32; 4], id: &str, text: &str, says: &str, tip: &str, (ready, lit): (bool, bool)) -> bool {
    let hit = p.pen.rect(at[0], at[1], at[2], at[3]);
    let resp = p.ui.interact(hit, p.ui.make_persistent_id(("pulse", id)), if ready { Sense::click() } else { Sense::hover() });
    p.ivory_cap(hit, &resp, ready, lit, false);
    p.ink_as((at[0] + at[2]) / 2.0, (at[1] + at[3]) / 2.0, 15.0, text, if ready { Color32::BLACK } else { Color32::from_gray(60) }, Lay::Middle);
    p.focus(&resp);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, ready, lit, says));
    resp.on_hover_text(tip).clicked()
}

/// `text` from `y` down on at most `rows` rows, the whole of it on hover.
pub(super) fn wrapped(p: &Page<'_>, y: f32, k: f32, rows: usize, text: &str, ink: Color32) {
    let mut job = eframe::egui::text::LayoutJob::simple(text.to_owned(), FontId::proportional(15.0 * k), ink, 346.0 * k);
    job.wrap.max_rows = rows;
    let laid = p.pen.painter.layout_job(job);
    let at = p.pen.p(478.0, y);
    p.named(Rect::from_min_size(at, laid.size()), text, text);
    p.pen.painter.galley(at, laid, ink);
}

/// START, or STOP while a pulse from this page is held. `why_not` is why START does nothing now.
pub(super) fn start_stop(p: &Page<'_>, held: Option<&PulseNow>, why_not: Option<&str>) -> Option<Ask> {
    let at = [620.0, 5.0, 704.0, 37.0];
    match held {
        Some(now) => {
            let tip = if now.from_window { "Let the two notes go. The FINE knob goes back to where it was" } else { "An assistant started this pulse. PANIC stops it" };
            key(p, at, "run", "STOP", "STOP PULSE", tip, (now.from_window, true)).then_some(Ask::Stop)
        }
        None => {
            let tip = why_not.unwrap_or("Strike the two notes once and hold them. The FINE knob of TRIM moves until the rate is right");
            key(p, at, "run", "START", "START PULSE", tip, (why_not.is_none(), false)).then_some(Ask::Start)
        }
    }
}

/// The tuning character's keys. `uncalibrated` names the panels STEADY has no calibration for. While
/// something plays that holds a choice back, each key is grey and says what.
pub(super) fn characters(p: &Page<'_>, now: Option<&CharacterNow>, amount: &mut f32, uncalibrated: &str) -> Option<Ask> {
    let set = now.map_or(TuningCharacter::Natural, |n| n.character);
    let waits = now.and_then(|n| n.waits.as_deref());
    let ready = now.is_some_and(|n| !n.busy) && waits.is_none();
    let place = |i: f32| [478.0 + 89.0 * i, 150.0, 478.0 + 89.0 * i + 79.0, 182.0];
    let mut ask = None;
    let natural = waits.unwrap_or("As the instrument is. Undoes the other two");
    if key(p, place(0.0), "natural", "NATURAL", "NATURAL", natural, (ready, set == TuningCharacter::Natural)) {
        ask = Some(TuningCharacter::Natural);
    }
    let steady = if uncalibrated.is_empty() {
        "Every key in tune, as the calibration measured it".to_owned()
    } else {
        format!("Needs a calibration of {uncalibrated}, which this window cannot make")
    };
    if key(p, place(1.0), "steady", "STEADY", "STEADY", waits.unwrap_or(&steady), (ready && uncalibrated.is_empty(), set == TuningCharacter::Steady)) {
        ask = Some(TuningCharacter::Steady);
    }
    let spread = matches!(set, TuningCharacter::Spread { .. });
    let of = |cents| TuningCharacter::Spread { cents, seed: DEFAULT_SPREAD_SEED };
    let adds = waits.unwrap_or("Adds to what the instrument does, another amount on every key");
    if key(p, place(2.0), "spread", "SPREAD", "SPREAD", adds, (ready, spread)) {
        ask = Some(of(*amount));
    }
    let label = format!("{amount:.0} CENTS");
    let most = waits.unwrap_or("The most SPREAD moves a key: 3, 6, 12 or 24 cents");
    if key(p, place(3.0), "amount", &label, "SPREAD AMOUNT", most, (ready, false)) {
        *amount = AMOUNTS.into_iter().find(|a| *a > *amount + 0.5).unwrap_or(AMOUNTS[0]);
        if spread {
            ask = Some(of(*amount));
        }
        p.ui.ctx().request_repaint();
    }
    ask.map(Ask::Character)
}

/// The time `unix_s` as the wall clock here shows it, with its day when that is not today.
fn clock(unix_s: u64) -> String {
    let Some(at) = i64::try_from(unix_s).ok().and_then(|s| jiff::Timestamp::from_second(s).ok()) else { return "an earlier time".into() };
    let at = at.to_zoned_datetime(jiff::tz::TimeZone::system());
    let today = at.date() == jiff::ZonedDateTime::now().date();
    at.strftime(if today { "%H:%M" } else { "%H:%M on %-d %b" }).to_string()
}

/// What the tuning of the pair was seen to do, never why: nothing here measures a cause.
fn seen(now: &PulseNow) -> Option<String> {
    let cents = now.pair_cents?;
    let (trim, against) = (PANELS[now.trim.min(2)], PANELS[now.against.min(2)]);
    Some(match now.earlier {
        Some((at, then)) => format!("{trim} against {against}: {}", drift::moved_in_words(cents - then, &clock(at), now.on_for_min)),
        None => format!("{trim} sounds {:.1} cents {} than {against} with the knobs alike", cents.abs(), if cents < 0.0 { "flatter" } else { "sharper" }),
    })
}

/// The held pulse, in the plan's place.
pub(super) fn show(p: &Page<'_>, k: f32, now: &PulseNow) {
    let line = |y, px, text: &str, ink| p.say(478.0, y, px, 348.0, text, ink, Lay::Left, "");
    let predicted = format!("Predicted {:.3} Hz", now.predicted_hz);
    match now.reading {
        Some((hz, sure)) => {
            line(54.0, 26.0, &format!("{hz:.3} Hz   measured"), AMBER);
            line(80.0, 15.0, &format!("{predicted}   ·   {:.0}% sure of the reading", 100.0 * sure), SILK);
        }
        None => {
            line(54.0, 26.0, if now.holding.is_some() { "No reading" } else { "Listening" }, AMBER);
            line(80.0, 15.0, &predicted, SILK);
        }
    }
    let (state, ink) = match &now.holding {
        Some(_) if now.settling => ("Not adjusting yet: clean again, still watching".to_owned(), AMBER),
        Some(why) => (format!("Not adjusting: {why}"), AMBER),
        None if now.locked => ("Adjusting to keep the rate".to_owned(), SILK),
        None => ("Adjusting to find the rate".to_owned(), SILK),
    };
    line(102.0, 15.0, &state, ink);
    line(124.0, 15.0, &now.calibration, SILK);
    if let Some(seen) = seen(now) {
        wrapped(p, 138.0, k, 2, &seen, SILK);
    }
    // The readings come from the run, not from a hand on the page.
    p.ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words say what was seen and since when, and name no cause.
    #[test]
    fn the_pair_s_drift_is_told_without_a_cause() {
        let mut now = PulseNow { trim: 2, against: 1, pair_cents: Some(-5.9), on_for_min: Some(100.0), ..Default::default() };
        assert_eq!(seen(&now).unwrap(), "RIGHT sounds 5.9 cents flatter than CENTER with the knobs alike");
        now.earlier = Some((ps3300_core::profile::now_unix_s() - 1, -3.8));
        let says = seen(&now).unwrap();
        assert!(says.starts_with("RIGHT against CENTER: 2.1 cents flatter than at ") && says.ends_with("the synth has been on for 1 h 40"), "{says}");
        assert!(!says.contains("because") && !says.contains("warm"), "{says}");
        now.earlier = Some((86_400 * 365, -3.8));
        assert!(seen(&now).unwrap().contains(" on "), "another day is named");
        now.pair_cents = None;
        assert_eq!(seen(&now), None, "nothing is said before the servo has read the pair");
    }
}
