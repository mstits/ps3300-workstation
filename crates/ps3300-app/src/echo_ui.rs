//! Echo cancelling as the window says it: the preset picker and the three values set by hand under
//! Custom, which the Settings window draws, and what Stage's meter of the synth in the mic reads.

use eframe::egui::{self, Ui};
use ps3300_audio::echo::AUTO_ON_DB;
use ps3300_core::settings::{ECHO_MS, EchoCancel, EchoLearning, EchoPreset};
use ps3300_midi::EchoStatus;

/// The meter's range, dB of synth against the rest of the mic.
const METER_DB: (f32, f32) = (-30.0, 6.0);

pub fn preset_label(p: EchoPreset) -> &'static str {
    match p {
        EchoPreset::Auto => "Auto",
        EchoPreset::Headphones => "Headphones (off)",
        EchoPreset::DeskSpeakers => "Desk speakers",
        EchoPreset::BigRoom => "Big room",
        EchoPreset::Custom => "Custom",
    }
}

pub fn preset_hint(p: EchoPreset) -> &'static str {
    match p {
        EchoPreset::Auto => "Takes the synth out of the mic while the mic hears it, and leaves the mic alone on headphones",
        EchoPreset::Headphones => "Off: the mic is read as it is",
        EchoPreset::DeskSpeakers => "Always on, for speakers near the mic",
        EchoPreset::BigRoom => "Always on, with a longer echo, for speakers across a room",
        EchoPreset::Custom => "Set the amount, the longest echo and the learning speed yourself",
    }
}

fn learning_label(l: EchoLearning) -> &'static str {
    match l {
        EchoLearning::Slow => "Slow",
        EchoLearning::Normal => "Normal",
        EchoLearning::Fast => "Fast",
    }
}

/// The preset picker. `id` tells the two windows' pickers apart.
pub fn preset_picker(ui: &mut Ui, id: &str, set: &mut EchoCancel) {
    let r = egui::ComboBox::from_id_salt((id, "echo-preset"))
        .selected_text(preset_label(set.preset))
        .width(140.0)
        .show_ui(ui, |ui| {
            for p in EchoPreset::ALL {
                ui.selectable_value(&mut set.preset, p, preset_label(p)).on_hover_text(preset_hint(p));
            }
        })
        .response;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Echo cancelling"));
    r.on_hover_text(preset_hint(set.preset));
}

/// The values set by hand. Nothing is drawn under any other preset.
pub fn by_hand(ui: &mut Ui, id: &str, set: &mut EchoCancel) {
    if set.preset != EchoPreset::Custom {
        return;
    }
    let amount = ui.label("Amount").id;
    ui.add(egui::DragValue::new(&mut set.amount_pct).range(0..=100).suffix("%"))
        .labelled_by(amount)
        .on_hover_text("How much of the synth to take out of the mic. Drag, or click and type");
    let longest = ui.label("Longest echo").id;
    ui.add(egui::DragValue::new(&mut set.longest_ms).range(ECHO_MS.0..=ECHO_MS.1).suffix(" ms"))
        .labelled_by(longest)
        .on_hover_text("From the synth's cable to the mic, the room's echo included. Raise it in a large room; changing it learns the room again");
    ui.label("Learning");
    let r = egui::ComboBox::from_id_salt((id, "echo-learning"))
        .selected_text(learning_label(set.learning))
        .width(70.0)
        .show_ui(ui, |ui| {
            for l in EchoLearning::ALL {
                ui.selectable_value(&mut set.learning, l, learning_label(l));
            }
        })
        .response;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Echo learning speed"));
    r.on_hover_text("Fast follows a moved mic or speaker sooner; Slow is steadier when nothing moves");
}

/// What the meter says, and whether it is a warning.
pub fn reading(echo: Option<EchoStatus>, synth_open: bool, set: &EchoCancel) -> (String, bool) {
    if !synth_open {
        return if set.runs().0 == Some(0) { ("off".into(), false) } else { ("needs the synth audio input, see Settings".into(), true) };
    }
    let Some(e) = echo else { return ("listening for the synth".into(), false) };
    let db = e.against_voice_db;
    match (db > AUTO_ON_DB, e.removing_pct) {
        (true, 0) => (format!("speakers reach the mic ({db:.0} dB): pick Auto, or use headphones"), true),
        (true, pct) if db > 0.0 => (format!("more synth than voice ({db:+.0} dB), taking out {pct}%: turn the speakers down"), true),
        (true, pct) => (format!("speakers reach the mic ({db:.0} dB), taking out {pct}%"), false),
        (false, 0) => ("the mic hears little of the synth".into(), false),
        (false, pct) => (format!("the mic hears little of the synth, taking out {pct}%"), false),
    }
}

/// The same in the few words Stage has room for.
pub fn reading_short(echo: Option<EchoStatus>, synth_open: bool, set: &EchoCancel) -> String {
    if !synth_open {
        return if set.runs().0 == Some(0) { "off".into() } else { "no synth audio".into() };
    }
    let Some(e) = echo else { return "listening".into() };
    match (e.against_voice_db > AUTO_ON_DB, e.removing_pct) {
        (true, 0) => "pick AUTO".into(),
        (false, 0) => "hears little".into(),
        (_, pct) => format!("taking out {pct}%"),
    }
}

/// How much of Stage's meter `db` of synth against the rest of the mic fills, 0 to 1.
pub fn share(db: f32) -> f32 {
    ((db - METER_DB.0) / (METER_DB.1 - METER_DB.0)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words warn when the speakers reach the mic and nothing is taken out, when the synth
    /// drowns the voice, and when there is no synth input to work from, and at no other time.
    #[test]
    fn the_reading_warns_only_when_there_is_something_to_do() {
        let at = |db, pct| Some(EchoStatus { against_voice_db: db, removing_pct: pct });
        let auto = EchoCancel::default();
        let off = EchoCancel { preset: EchoPreset::Headphones, ..auto };
        assert!(reading(at(-6.0, 0), true, &off).1 && reading(at(-6.0, 0), true, &off).0.contains("headphones"));
        assert!(!reading(at(-6.0, 100), true, &auto).1);
        assert!(reading(at(3.0, 100), true, &auto).0.contains("turn the speakers down"));
        assert!(!reading(at(-20.0, 0), true, &auto).1);
        assert!(!reading(None, true, &auto).1);
        assert!(reading(None, false, &auto).1 && !reading(None, false, &off).1);
    }

    /// Stage names the synth's missing sound as it does beside the jack, and only while cancelling is
    /// on. Seen failing with the older "no synth input".
    #[test]
    fn stage_says_there_is_no_synth_audio() {
        let auto = EchoCancel::default();
        assert_eq!(reading_short(None, false, &auto), "no synth audio");
        assert_eq!(reading_short(None, false, &EchoCancel { preset: EchoPreset::Headphones, ..auto }), "off");
    }

    /// The meter is empty at the foot of its range and full at the top, and passes AUTO's mark only over
    /// the level AUTO starts at.
    #[test]
    fn the_meter_follows_the_level() {
        assert_eq!([-40.0, -30.0, -12.0, 6.0, 20.0].map(share), [0.0, 0.0, 0.5, 1.0, 1.0]);
        let auto = share(AUTO_ON_DB);
        assert!(auto > 0.0 && auto < 1.0 && share(AUTO_ON_DB - 0.5) < auto && share(AUTO_ON_DB + 0.5) > auto);
    }
}
