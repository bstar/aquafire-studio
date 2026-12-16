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
    /// Notes put where they are wanted by hand, over what the tuning decided; in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<TuneNote>,
}

/// A stretch of the song whose sung note is put on a pitch by hand.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TuneNote {
    pub from_s: f64,
    pub to_s: f64,
    /// Where the note sits, MIDI (60 is C4; 60.25 a quarter of a semitone above it).
    pub pitch: f32,
}

/// A MIDI pitch as it is said: "A3", "C#4 +20" (cents above), "B3 -15".
pub fn pitch_text(pitch: f32) -> String {
    let near = pitch.round();
    let cents = ((pitch - near) * 100.0).round() as i32;
    let name = crate::tab::pitch_name(near.clamp(0.0, 127.0) as u8);
    if cents == 0 { name } else { format!("{name} {cents:+}") }
}

/// The MIDI pitch `text` says: a note name with its octave and maybe cents ("A3", "c#4+20",
/// "Bb3 -15"), or a MIDI number ("57", "57.2").
pub fn parse_pitch(text: &str) -> Option<f32> {
    let s: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Ok(v) = s.parse::<f32>() {
        return (0.0..=127.0).contains(&v).then_some(v);
    }
    let mut chars = s.chars();
    let mut semi = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let rest = match rest.chars().next()? {
        '#' => {
            semi += 1;
            &rest[1..]
        }
        'b' => {
            semi -= 1;
            &rest[1..]
        }
        _ => rest,
    };
    let cut = rest.char_indices().skip(1).find(|(_, c)| *c == '+' || *c == '-').map_or(rest.len(), |(i, _)| i);
    let octave: i32 = rest[..cut].parse().ok()?;
    let cents: f32 = if cut < rest.len() { rest[cut..].parse().ok()? } else { 0.0 };
    let v = ((octave + 1) * 12 + semi) as f32 + cents / 100.0;
    (0.0..=127.0).contains(&v).then_some(v)
}

impl Tune {
    /// Puts what is sung from `from_s` to `to_s` on `pitch`, or with none gives that
    /// stretch back to the tuning. Notes already pinned there give way.
    pub fn pin(&mut self, from_s: f64, to_s: f64, pitch: Option<f32>) {
        const LEAST: f64 = 0.02;
        let mut kept = Vec::with_capacity(self.notes.len() + 2);
        for n in self.notes.drain(..) {
            if n.from_s < from_s - LEAST {
                kept.push(TuneNote { to_s: n.to_s.min(from_s), ..n });
            }
            if n.to_s > to_s + LEAST {
                kept.push(TuneNote { from_s: n.from_s.max(to_s), ..n });
            }
        }
        if let Some(pitch) = pitch {
            kept.push(TuneNote { from_s, to_s, pitch });
        }
        kept.sort_by(|a, b| a.from_s.total_cmp(&b.from_s));
        self.notes = kept;
    }

    /// Time `len_s` put in at `at_s`: later notes move later.
    pub fn insert_time(&mut self, at_s: f64, len_s: f64) {
        for n in &mut self.notes {
            if n.from_s >= at_s - 1e-6 {
                n.from_s += len_s;
            }
            if n.to_s > at_s + 1e-6 {
                n.to_s += len_s;
            }
        }
    }

    /// `a..b` taken out: notes inside go, later ones move earlier.
    pub fn remove_time(&mut self, a: f64, b: f64) {
        self.pin(a, b, None);
        for n in &mut self.notes {
            if n.from_s >= b - 1e-6 {
                n.from_s -= b - a;
            }
            if n.to_s >= b - 1e-6 {
                n.to_s -= b - a;
            }
        }
    }

    pub fn describe(&self, to: &str) -> String {
        let key = self.key.as_ref().map(|k| format!(", else {k}")).unwrap_or_default();
        let by_hand = match self.notes.len() {
            0 => String::new(),
            1 => ", 1 note set by hand".into(),
            n => format!(", {n} notes set by hand"),
        };
        format!("{:.0}% to {to}{key}{by_hand}", self.amount * 100.0)
    }
}

#[cfg(test)]
mod tune_tests {
    use super::*;

    #[test]
    fn a_tuning_keeps_notes_set_by_hand_and_pitches_are_said_and_read() {
        let mut t = Tune { to: 1, amount: 1.0, key: None, notes: Vec::new() };
        t.pin(10.0, 12.0, Some(57.0));
        t.pin(11.0, 11.5, Some(59.0));
        assert_eq!(t.notes.iter().map(|n| (n.from_s, n.to_s, n.pitch)).collect::<Vec<_>>(), vec![(10.0, 11.0, 57.0), (11.0, 11.5, 59.0), (11.5, 12.0, 57.0)]);
        assert_eq!(t.describe("Lead"), "100% to Lead, 3 notes set by hand");
        t.insert_time(11.0, 1.0);
        assert_eq!((t.notes[0].to_s, t.notes[1].from_s, t.notes[2].to_s), (11.0, 12.0, 13.0));
        t.remove_time(11.0, 12.0);
        t.pin(0.0, 11.6, None);
        assert_eq!(t.notes, vec![TuneNote { from_s: 11.6, to_s: 12.0, pitch: 57.0 }]);
        assert_eq!((pitch_text(57.0), pitch_text(61.2), pitch_text(58.85)), ("A3".to_string(), "C#4 +20".to_string(), "B3 -15".to_string()));
        assert_eq!((parse_pitch("A3"), parse_pitch("c#4 +20"), parse_pitch("Bb3-15"), parse_pitch("57.5"), parse_pitch("H2")), (Some(57.0), Some(61.2), Some(57.85), Some(57.5), None));
    }
}
