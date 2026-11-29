//! Tablature for a guitar track: the key, the chords and where each note is fretted, written
//! by the connected assistant from listening to the track. It is a reading aid: nothing here
//! plays. Positions are bar numbers with a fraction (17.5 is beat 3 of bar 17 in 4/4), so a
//! tab stays on the song's grid.

use serde::{Deserialize, Serialize};

/// Standard tuning, lowest string first (E2 A2 D3 G3 B3 E4).
pub const STANDARD_TUNING: [u8; 6] = [40, 45, 50, 55, 59, 64];
const NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabChord {
    pub bar: f64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabNote {
    pub bar: f64,
    /// 1 is the highest string, as tab is written.
    pub string: u8,
    pub fret: u8,
    /// How long it rings, in beats (0: not given).
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub beats: f32,
    /// How it is played, as tab writes it: "h" hammer-on, "p" pull-off, "/" slide, "b" bend,
    /// "~" vibrato, "x" dead note, "PM" palm mute.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub how: String,
}

/// One guitar of the track ("Rhythm", "Lead"): a stem often holds more than one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabPart {
    pub name: String,
    #[serde(default)]
    pub notes: Vec<TabNote>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    /// "C major", "A minor".
    #[serde(default)]
    pub key: String,
    /// MIDI note of each open string, lowest first.
    #[serde(default = "standard")]
    pub tuning: Vec<u8>,
    #[serde(default)]
    pub capo: u8,
    /// What the assistant found, and how sure it is, in a few lines.
    #[serde(default)]
    pub summary: String,
    /// In bar order; each lasts until the next.
    #[serde(default)]
    pub chords: Vec<TabChord>,
    #[serde(default)]
    pub parts: Vec<TabPart>,
}

fn standard() -> Vec<u8> {
    STANDARD_TUNING.to_vec()
}

impl Default for Tab {
    fn default() -> Tab {
        Tab { key: String::new(), tuning: standard(), capo: 0, summary: String::new(), chords: vec![], parts: vec![] }
    }
}

/// "E2", "Bb3", "F#4" → MIDI note.
pub fn parse_pitch(s: &str) -> Option<u8> {
    let s = s.trim();
    let split = s.find(|c: char| c.is_ascii_digit() || c == '-')?;
    let (name, octave) = s.split_at(split);
    let mut chars = name.chars();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let shift = match chars.as_str() {
        "" => 0,
        "#" => 1,
        "b" => -1,
        _ => return None,
    };
    let n = (octave.parse::<i32>().ok()? + 1) * 12 + base + shift;
    (0..=127).contains(&n).then_some(n as u8)
}

pub fn pitch_name(midi: u8) -> String {
    format!("{}{}", NAMES[midi as usize % 12], midi as i32 / 12 - 1)
}

impl Tab {
    pub fn strings(&self) -> usize {
        self.tuning.len()
    }

    /// "E A D G B E", lowest string first.
    pub fn tuning_label(&self) -> String {
        self.tuning.iter().map(|m| NAMES[*m as usize % 12]).collect::<Vec<_>>().join(" ")
    }

    /// The open string's note name for tab line `string` (1 = highest).
    pub fn string_name(&self, string: u8) -> &'static str {
        self.tuning.len().checked_sub(string as usize).and_then(|i| self.tuning.get(i)).map_or("", |m| NAMES[*m as usize % 12])
    }

    /// The note a fretted position sounds, capo included.
    pub fn pitch(&self, n: &TabNote) -> Option<u8> {
        let open = *self.tuning.get(self.tuning.len().checked_sub(n.string as usize)?)?;
        Some(open.saturating_add(self.capo).saturating_add(n.fret).min(127))
    }

    /// The chord sounding at `bar`.
    pub fn chord_at(&self, bar: f64) -> Option<&TabChord> {
        self.chords.iter().take_while(|c| c.bar <= bar + 1e-6).last()
    }

    pub fn note_count(&self) -> usize {
        self.parts.iter().map(|p| p.notes.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.chords.is_empty() && self.note_count() == 0 && self.key.is_empty() && self.summary.is_empty()
    }

    /// Chords and notes in bar order, no empty parts.
    pub fn tidy(&mut self) {
        self.chords.sort_by(|a, b| a.bar.total_cmp(&b.bar));
        for p in &mut self.parts {
            p.notes.sort_by(|a, b| a.bar.total_cmp(&b.bar).then(b.string.cmp(&a.string)));
        }
        self.parts.retain(|p| !p.notes.is_empty());
    }

    /// The chords of bars `from..to`, one line: "C | G | F | F". A bar with two chords reads
    /// "C G"; a bar with no change repeats the one sounding.
    pub fn chord_line(&self, from: u32, to: u32) -> String {
        (from..to)
            .map(|bar| {
                let here: Vec<&str> = self.chords.iter().filter(|c| c.bar >= bar as f64 - 1e-6 && c.bar < bar as f64 + 1.0 - 1e-6).map(|c| c.name.as_str()).collect();
                let lead = self.chord_at(bar as f64).filter(|c| c.bar < bar as f64 - 1e-6).map(|c| c.name.as_str());
                match (here.is_empty(), here.first().is_some_and(|_| self.chords.iter().any(|c| (c.bar - bar as f64).abs() < 1e-6))) {
                    (true, _) => lead.unwrap_or("-").to_string(),
                    (false, true) => here.join(" "),
                    (false, false) => lead.into_iter().chain(here).collect::<Vec<_>>().join(" "),
                }
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitches_parse_and_strings_count_from_the_top() {
        assert_eq!(parse_pitch("E2"), Some(40));
        assert_eq!(parse_pitch("Bb3"), Some(58));
        assert_eq!(parse_pitch("f#4"), Some(66));
        assert_eq!(parse_pitch("H2"), None);
        let t = Tab::default();
        assert_eq!(t.tuning_label(), "E A D G B E");
        assert_eq!(t.string_name(6), "E");
        assert_eq!(t.string_name(2), "B");
        // A string, fret 3 is C3.
        assert_eq!(t.pitch(&TabNote { bar: 1.0, string: 5, fret: 3, beats: 0.0, how: String::new() }).map(pitch_name).as_deref(), Some("C3"));
        assert_eq!(t.pitch(&TabNote { bar: 1.0, string: 7, fret: 0, beats: 0.0, how: String::new() }), None);
    }

    #[test]
    fn chords_last_until_the_next_and_read_as_a_line() {
        let c = |bar, name: &str| TabChord { bar, name: name.into() };
        let t = Tab { chords: vec![c(1.0, "C"), c(2.5, "G"), c(3.0, "F")], ..Tab::default() };
        assert_eq!(t.chord_at(2.25).map(|c| c.name.as_str()), Some("C"));
        assert_eq!(t.chord_at(2.5).map(|c| c.name.as_str()), Some("G"));
        assert_eq!(t.chord_line(1, 5), "C | C G | F | F");
    }
}
