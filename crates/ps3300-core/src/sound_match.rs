//! Read-only similarity search over actual recorded takes. Missing evidence is
//! never filled from knob positions or from another entry.
use crate::atlas::{AtlasEntry, Descriptors};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct SoundTarget {
    /// Restrict comparison to the same MIDI key.
    pub key: Option<u8>,
    /// Power-weighted spectral centroid, 50 to 12000 Hz. Use version 2 atlas readings.
    pub centroid_hz: Option<f32>,
    /// Measured attack or release in milliseconds.
    pub attack_ms: Option<f32>,
    pub release_ms: Option<f32>,
    /// Sustain level, -120 to 0 dB.
    pub sustain_db: Option<f32>,
}

impl SoundTarget {
    pub fn check(&self) -> Result<(), String> {
        if self.key.is_some_and(|k| k > 127) {
            return Err("The MIDI key must be between 0 and 127".into());
        }
        let mut any = false;
        for (v, lo, hi, name) in [
            (self.centroid_hz, 50., 12000., "centroid_hz"),
            (self.attack_ms, 0., 120000., "attack_ms"),
            (self.release_ms, 0., 120000., "release_ms"),
            (self.sustain_db, -120., 0., "sustain_db"),
        ] {
            if let Some(v) = v {
                any = true;
                if !(lo..=hi).contains(&v) {
                    return Err(format!("{name} must be in {lo} to {hi}"));
                }
            }
        }
        if !any {
            return Err("Give at least one sound measurement to match".into());
        }
        Ok(())
    }

    pub fn distance(&self, key: u8, d: &Descriptors) -> Option<f32> {
        if d.verdict != "ok" || self.key.is_some_and(|k| k != key) {
            return None;
        }
        let mut squared = 0.;
        let mut n = 0;
        // One octave, a doubling of (time + 10 ms), and 6 dB each cost one unit.
        for (target, measured, pad) in [
            (self.centroid_hz, d.centroid_hz, 0.),
            (self.attack_ms, d.attack_ms, 10.),
            (self.release_ms, d.release_ms, 10.),
        ] {
            if let Some(t) = target {
                let m = measured?;
                if m < 0. {
                    return None;
                }
                squared += ((m + pad) / (t + pad)).log2().powi(2);
                n += 1;
            }
        }
        if let Some(t) = self.sustain_db {
            squared += ((d.sustain_db? - t) / 6.).powi(2);
            n += 1;
        }
        let distance = (squared / n as f32).sqrt();
        distance.is_finite().then_some(distance)
    }

    pub fn rank<'a>(
        &self,
        entries: impl Iterator<Item = &'a AtlasEntry>,
        limit: usize,
    ) -> (Vec<(&'a AtlasEntry, f32)>, usize) {
        let mut candidates: Vec<_> = entries
            .filter_map(|e| {
                if self.centroid_hz.is_some() && e.version != crate::atlas::ATLAS_VERSION {
                    return None;
                }
                let p = e.explored.as_ref()?;
                Some((e, self.distance(p.key, &p.descriptors)?))
            })
            .collect();
        let total = candidates.len();
        let compare = |a: &(&AtlasEntry, f32), b: &(&AtlasEntry, f32)| {
            a.1.total_cmp(&b.1)
                .then(b.0.rated_at_unix_s.cmp(&a.0.rated_at_unix_s))
                .then(a.0.id.cmp(&b.0.id))
        };
        if total > limit {
            candidates.select_nth_unstable_by(limit, compare);
            candidates.truncate(limit);
        }
        candidates.sort_by(compare);
        (candidates, total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distance_requires_valid_matching_evidence() {
        let target = SoundTarget {
            key: Some(60),
            centroid_hz: Some(500.),
            attack_ms: Some(20.),
            ..Default::default()
        };
        let mut d = Descriptors {
            verdict: "ok".into(),
            centroid_hz: Some(500.),
            ..Default::default()
        };
        assert!(target.check().is_ok());
        assert!(target.distance(60, &d).is_none());
        d.attack_ms = Some(20.);
        assert_eq!(target.distance(60, &d), Some(0.));
        assert!(target.distance(61, &d).is_none());
        d.centroid_hz = Some(1000.);
        d.attack_ms = Some(50.);
        assert_eq!(target.distance(60, &d), Some(1.));
        d.verdict = "wrong_note".into();
        assert!(target.distance(60, &d).is_none());
        assert!(SoundTarget::default().check().is_err());
        assert!(
            SoundTarget {
                attack_ms: Some(f32::NAN),
                ..target
            }
            .check()
            .is_err()
        );
    }
}
