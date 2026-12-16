//! What a harmony track sings: another track's line, some scale steps away in a key, with
//! stretches that sing another interval or nothing.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Harmony {
    /// The id of the track whose line it sings.
    pub of: u32,
    /// Scale steps away in the key: 2 a third above, −2 a third below.
    pub steps: i32,
    /// Always this many semitones away instead, whatever the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semitones: Option<f32>,
    /// The key, as "A minor".
    pub key: String,
    /// Stretches that differ from the rest, in time order, never overlapping.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<HarmonyPart>,
    /// Sung as a second singer would: each note the chord's (a fourth where a third would
    /// clash), in tune, a moment late and in a voice of its own. Without it: the line
    /// copied the same distance away all through.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub voice: bool,
}

/// A stretch of a harmony with its own interval, or silent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HarmonyPart {
    pub from_s: f64,
    pub to_s: f64,
    /// Scale steps away here; `None`: the harmony does not sing here.
    pub steps: Option<i32>,
}

impl Harmony {
    /// Makes `from_s..to_s` sing `steps` (or nothing), in place of what was set there.
    pub fn set_part(&mut self, from_s: f64, to_s: f64, steps: Option<i32>) {
        let mut out: Vec<HarmonyPart> = Vec::new();
        for p in self.parts.drain(..) {
            if p.from_s < from_s - 1e-6 {
                out.push(HarmonyPart { to_s: p.to_s.min(from_s), ..p });
            }
            if p.to_s > to_s + 1e-6 {
                out.push(HarmonyPart { from_s: p.from_s.max(to_s), ..p });
            }
        }
        out.push(HarmonyPart { from_s, to_s, steps });
        out.retain(|p| p.to_s - p.from_s > 1e-3);
        out.sort_by(|a, b| a.from_s.total_cmp(&b.from_s));
        self.parts = out;
    }

    /// The part at `t_s`, when there is one.
    pub fn part_at(&self, t_s: f64) -> Option<&HarmonyPart> {
        self.parts.iter().find(|p| t_s >= p.from_s && t_s < p.to_s)
    }

    /// "a third above in A minor", "5 semitones below".
    pub fn describe(&self) -> String {
        match self.semitones {
            Some(st) => format!("{:.0} semitone{} {}", st.abs(), if st.abs() == 1.0 { "" } else { "s" }, if st > 0.0 { "above" } else { "below" }),
            None => format!("{} in {}{}", interval_name(self.steps), self.key, if self.voice { ", as a second voice" } else { "" }),
        }
    }
}

/// "a third above" for 2, "a fourth below" for −3, "the same note" for 0.
pub fn interval_name(steps: i32) -> String {
    let size = match steps.abs() {
        0 => return "the same note".into(),
        1 => "a second".to_string(),
        2 => "a third".to_string(),
        3 => "a fourth".to_string(),
        4 => "a fifth".to_string(),
        5 => "a sixth".to_string(),
        6 => "a seventh".to_string(),
        7 => "an octave".to_string(),
        k => format!("{k} steps"),
    };
    format!("{size} {}", if steps > 0 { "above" } else { "below" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_takes_the_place_of_what_was_there() {
        let mut h = Harmony { of: 1, steps: 2, semitones: None, key: "A minor".into(), parts: Vec::new(), voice: false };
        h.set_part(10.0, 20.0, Some(-2));
        h.set_part(14.0, 16.0, None);
        assert_eq!(h.parts.iter().map(|p| (p.from_s, p.to_s, p.steps)).collect::<Vec<_>>(), vec![(10.0, 14.0, Some(-2)), (14.0, 16.0, None), (16.0, 20.0, Some(-2))]);
        h.set_part(5.0, 30.0, Some(4));
        assert_eq!(h.parts.len(), 1);
        assert_eq!(h.part_at(12.0).and_then(|p| p.steps), Some(4));
        assert!(h.part_at(30.0).is_none());
        assert_eq!(h.describe(), "a third above in A minor");
        assert_eq!(interval_name(-3), "a fourth below");
    }
}

/// Pitch correction on a sung track: its notes are moved to where another track (the part
/// sung in tune: a vocal stem) has them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tune {
    /// The track followed: its id.
    pub to: u32,
    /// How much of the way each note is moved, 0 to 1.
    pub amount: f32,
    /// Where the followed track sings nothing near, notes go to the nearest note of this
    /// key ("A minor") when they are close; with none they are left as sung.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl Tune {
    pub fn describe(&self, to: &str) -> String {
        let key = self.key.as_ref().map(|k| format!(", else {k}")).unwrap_or_default();
        format!("{:.0}% to {to}{key}", self.amount * 100.0)
    }
}
