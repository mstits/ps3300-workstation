//! What the player keeps as it is that a sentence has to change: its words, by the names the Keep
//! window has, and one button that lets go of that and of nothing else. For every page a sentence
//! starts from. Which pins are in the way is `Policy::kept_from_its_phrase`'s to say.

use eframe::egui::Ui;
use ps3300_core::keep::Pin;
use ps3300_core::parts::list_words;

use super::super::Ps3300App;
use super::{ATTACKS, plain};

/// Each of `pins` by its name, the attack of all three panels as the one thing the window keeps it as.
fn each(pins: &[Pin]) -> Vec<String> {
    let whole = ATTACKS.iter().all(|a| pins.contains(a));
    let mut names: Vec<String> = pins.iter().filter(|p| !(whole && ATTACKS.contains(p))).map(|p| plain(&p.name())).collect();
    if whole {
        names.push("the attack".into());
    }
    names
}

/// "LEFT", "LEFT and the attack", "CENTER CUT OFF".
pub(in crate::app) fn names(pins: &[Pin]) -> String {
    list_words(&each(pins).iter().map(String::as_str).collect::<Vec<_>>())
}

/// `one` for a single name and `more` for several.
pub(in crate::app) fn by_number<'a>(pins: &[Pin], one: &'a str, more: &'a str) -> &'a str {
    if each(pins).len() == 1 { one } else { more }
}

/// Why nothing that has to change `pins` can start.
pub(in crate::app) fn in_the_way(pins: &[Pin]) -> String {
    let (as_is, it) = (by_number(pins, "it is", "they are"), by_number(pins, "it", "them"));
    format!("You keep {} as {as_is}, and this has to change {it}.", names(pins))
}

/// What keeping `pins` does to a sentence that plays.
pub(in crate::app) fn held_still(pins: &[Pin]) -> String {
    let (as_is, it) = (by_number(pins, "it is", "they are"), by_number(pins, "it", "them"));
    format!("You keep {} as {as_is} now, so this cannot change {it}.", names(pins))
}

/// The button that lets go of `pins`. True when it was pressed.
pub(in crate::app) fn button(ui: &mut Ui, pins: &[Pin]) -> bool {
    // The line beside it names every one. A button with a list on it does not fit a small window.
    let label = match each(pins).len() {
        1 | 2 => format!("Let go of {}", names(pins)),
        n => format!("Let go of these {n}"),
    };
    ui.button(label).on_hover_text("What else you keep stays as it is").clicked()
}

impl Ps3300App {
    /// Let go of `pins` and of nothing else.
    pub(in crate::app) fn let_go_of(&mut self, pins: &[Pin]) {
        self.keep_or_let_go(pins, false, &names(pins));
    }
}

#[cfg(test)]
mod tests {
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::CcTarget;

    use super::*;

    #[test]
    fn what_is_kept_goes_by_the_keep_windows_names() {
        let cutoff = Pin::Control(CcTarget::Panel(1), panel::DLPF_CUTOFF);
        assert_eq!(names(&[Pin::Panel(0)]), "LEFT");
        assert_eq!(names(&[ATTACKS[0], Pin::Panel(0), ATTACKS[1], ATTACKS[2]]), "LEFT and the attack");
        assert_eq!(names(&[ATTACKS[1], ATTACKS[2], cutoff]), "CENTER attack, RIGHT attack and CENTER CUT OFF");
        assert_eq!(in_the_way(&ATTACKS), "You keep the attack as it is, and this has to change it.");
        assert_eq!(in_the_way(&[Pin::Panel(0), Pin::Panel(1)]), "You keep LEFT and CENTER as they are, and this has to change them.");
        assert_eq!(held_still(&[Pin::Panel(2)]), "You keep RIGHT as it is now, so this cannot change it.");
        assert_eq!(held_still(&[Pin::Panel(0), cutoff]), "You keep LEFT and CENTER CUT OFF as they are now, so this cannot change them.");
    }
}
