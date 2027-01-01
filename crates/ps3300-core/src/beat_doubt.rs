//! When a beat servo may act on a reading.
//!
//! A held pair's beat reaches the servo through an audio input, with everything else that sounds.
//! A servo that trims FINE on a reading that is not the pair's pulls the pair off the rate it
//! holds. [`SureGate`] keeps it still: any [`Doubt`] closes the gate, and it opens again only once
//! the beat has read clean for [`SURE_FOR_S`] and for [`SURE_READINGS`] readings in a row. The
//! notes sound on all the while.

use serde::Serialize;

/// Seconds since the last doubt before the servo may act again.
pub const SURE_FOR_S: f64 = 8.0;
/// Clean readings in a row it takes as well.
pub const SURE_READINGS: u32 = 2;
/// A reading under this confidence is a doubt: the floor READ on the Pulse page uses.
pub const SURE_CONFIDENCE: f64 = 0.7;

const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

/// Why a reading is not to be acted on.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Doubt {
    /// The window held no beat at all.
    NoBeat,
    /// A beat, read with less than [`SURE_CONFIDENCE`].
    Unsure { confidence: f64 },
    /// A key other than the held one is down on a panel of the pair (0 to 2).
    KeyOnPair { panel: u8, key: u8 },
    /// A key on a free panel has a partial inside the band the beat is read from.
    KeyInBand { panel: u8, key: u8 },
    /// Two rates beat in the band at once.
    TwoRates { rate_hz: f64, other_hz: f64 },
}

impl Doubt {
    /// What there is to doubt in one reading: the rate and confidence the estimator gave, and the
    /// second rate it found beside it. `None` for a clean one.
    pub fn in_reading(reading: Option<(f64, f64)>, other_hz: Option<f64>) -> Option<Self> {
        let Some((rate_hz, confidence)) = reading.filter(|(r, c)| r.is_finite() && c.is_finite()) else {
            return Some(Self::NoBeat);
        };
        if let Some(other_hz) = other_hz {
            return Some(Self::TwoRates { rate_hz, other_hz });
        }
        (confidence < SURE_CONFIDENCE).then_some(Self::Unsure { confidence })
    }

    /// In words for the page and the log.
    pub fn says(&self) -> String {
        let panel = |p: u8| PANEL_NAMES[usize::from(p.min(2))];
        match *self {
            Self::NoBeat => "no beat can be read".into(),
            Self::Unsure { confidence } => format!("{:.0}% sure, needs {:.0}%", 100.0 * confidence, 100.0 * SURE_CONFIDENCE),
            Self::KeyOnPair { panel: p, .. } => format!("a key is down on {}", panel(p)),
            Self::KeyInBand { panel: p, .. } => format!("a {} key sounds near the pulse", panel(p)),
            Self::TwoRates { rate_hz, other_hz } => format!("two rates, {rate_hz:.2} and {other_hz:.2} Hz"),
        }
    }
}

/// Whether the servo may act, over time.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SureGate {
    /// The newest doubt and when it was last there, seconds since the hold began. `None` once the
    /// gate has opened again, and before any doubt.
    held: Option<(Doubt, f64)>,
    clean: u32,
}

impl SureGate {
    /// There is `why` to doubt at `t_s`: the servo leaves FINE alone from here on.
    pub fn doubt(&mut self, t_s: f64, why: Doubt) {
        self.held = Some((why, t_s));
        self.clean = 0;
    }

    /// A clean reading came at `t_s`. True when the servo may act on it.
    pub fn clean(&mut self, t_s: f64) -> bool {
        let Some((_, since)) = &self.held else { return true };
        self.clean += 1;
        if self.clean >= SURE_READINGS && t_s - since >= SURE_FOR_S {
            self.held = None;
        }
        self.held.is_none()
    }

    /// Why the servo is not acting, `None` while it is.
    pub fn holding(&self) -> Option<&Doubt> {
        self.held.as_ref().map(|(why, _)| why)
    }

    /// The doubt is over and the gate is counting clean readings before it opens.
    pub fn settling(&self) -> bool {
        self.held.is_some() && self.clean > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_is_doubted_for_what_is_wrong_with_it() {
        assert_eq!(Doubt::in_reading(Some((1.0, 0.95)), None), None);
        assert_eq!(Doubt::in_reading(Some((1.0, SURE_CONFIDENCE)), None), None);
        assert_eq!(Doubt::in_reading(None, None), Some(Doubt::NoBeat));
        assert_eq!(Doubt::in_reading(Some((1.0, f64::NAN)), None), Some(Doubt::NoBeat));
        assert_eq!(Doubt::in_reading(Some((1.0, 0.45)), None), Some(Doubt::Unsure { confidence: 0.45 }));
        assert_eq!(Doubt::in_reading(Some((1.0, 0.99)), Some(1.6)), Some(Doubt::TwoRates { rate_hz: 1.0, other_hz: 1.6 }));
        assert_eq!(Doubt::Unsure { confidence: 0.45 }.says(), "45% sure, needs 70%");
        assert_eq!(Doubt::KeyOnPair { panel: 1, key: 60 }.says(), "a key is down on CENTER");
    }

    /// After a doubt neither time alone nor readings alone open the gate. Seen failing with
    /// `clean` returning true at once.
    #[test]
    fn the_gate_opens_only_after_a_set_time_and_two_clean_readings() {
        let mut g = SureGate::default();
        assert!(g.clean(4.0), "nothing has been doubted yet");
        g.doubt(10.0, Doubt::NoBeat);
        assert!(!g.clean(14.3) && g.settling(), "one clean reading");
        assert!(!g.clean(17.9), "two, but the doubt is 7.9 s old");
        assert!(g.clean(18.0) && g.holding().is_none(), "8 s and three");
        assert!(g.clean(22.0), "and it stays open");

        g.doubt(30.0, Doubt::Unsure { confidence: 0.2 });
        assert!(!g.clean(60.0), "half a minute old, but the first clean reading");
        assert!(g.clean(64.0));

        // A doubt that lasts, as a key held down does, moves the start of the wait with it.
        g.doubt(70.0, Doubt::KeyOnPair { panel: 2, key: 60 });
        assert!(!g.clean(74.0));
        g.doubt(75.0, Doubt::KeyOnPair { panel: 2, key: 60 });
        assert!(!g.clean(79.0) && !g.clean(82.9));
        assert!(g.clean(83.0));
    }
}
