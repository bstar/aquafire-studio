//! How a recorded take measures up to the stem it replaces (BASELINE › Producer). A recorded
//! track is linked to a reference stem ([`crate::Track::reference`]); grading a take compares
//! the two where the take plays and leaves a [`Grade`] on the track: a score, the figures
//! behind it, what to work on in words, and [`Mark`]s at the places in the song that need a
//! second listen.

use serde::{Deserialize, Serialize};

/// One take against the reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grade {
    /// The take's id on its track.
    pub take: u32,
    /// The id of the track it was measured against.
    pub reference: u32,
    /// 0 to 100: timing alone, or timing and pitch in equal parts for a voice.
    pub score: u8,
    pub timing: Timing,
    /// A voice only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<Pitch>,
    /// How alike the notes are, 0 to 100 (an instrument only): the share of beats whose
    /// notes match the reference's. `None` where there was too little to compare.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_alike: Option<u8>,
    /// What stood out, most important first, in plain words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Places to listen to again, in time order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Mark>,
}

/// Where the take sits against the reference, half bar by half bar.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Timing {
    pub score: u8,
    /// Where the take sits on the whole, ms: + is late (behind the reference), − early.
    pub offset_ms: f32,
    /// How far it moves around that, ms (half of the half bars are closer than this).
    pub spread_ms: f32,
    /// Share of the measured half bars within 25 ms of the reference, percent.
    pub tight_pct: f32,
    /// Half bars where take and reference are in step enough to be timed.
    pub measured: u32,
    /// Half bars where they are not (a different part, or one of them silent): not scored.
    pub apart: u32,
}

/// The sung pitch against the reference's, where both are singing.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Pitch {
    pub score: u8,
    /// Where the voice sits on the whole, cents: + is sharp, − flat.
    pub offset_cents: f32,
    /// Share of the singing within 35 cents of the reference, percent.
    pub in_tune_pct: f32,
    /// Share of the reference's singing that the take sings too, percent.
    pub sung_pct: f32,
    /// Whole octaves the take is sung above (+) or below (−) the reference: not a fault.
    #[serde(default)]
    pub octave: i8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkKind {
    Early,
    Late,
    /// Uneven: notes land on both sides of the reference.
    Loose,
    /// The reference plays here and the take does not.
    Missed,
    /// The take plays where the reference does not.
    Extra,
    /// The notes differ from the reference's: a possible wrong note or chord.
    Notes,
    Sharp,
    Flat,
    /// The pitch wanders around the reference's.
    Wavering,
}

impl MarkKind {
    pub fn label(self) -> &'static str {
        match self {
            MarkKind::Early => "early",
            MarkKind::Late => "late",
            MarkKind::Loose => "uneven",
            MarkKind::Missed => "missed",
            MarkKind::Extra => "extra",
            MarkKind::Notes => "notes",
            MarkKind::Sharp => "sharp",
            MarkKind::Flat => "flat",
            MarkKind::Wavering => "pitch",
        }
    }
    /// Kinds that are one complaint: dismissing one of them over a stretch dismisses the
    /// others there too (a bar called late may be called uneven the next time).
    pub fn family(self) -> u8 {
        match self {
            MarkKind::Early | MarkKind::Late | MarkKind::Loose => 0,
            MarkKind::Sharp | MarkKind::Flat | MarkKind::Wavering => 1,
            MarkKind::Notes => 2,
            MarkKind::Missed => 3,
            MarkKind::Extra => 4,
        }
    }
    pub fn parse(s: &str) -> Option<MarkKind> {
        [MarkKind::Early, MarkKind::Late, MarkKind::Loose, MarkKind::Missed, MarkKind::Extra, MarkKind::Notes, MarkKind::Sharp, MarkKind::Flat, MarkKind::Wavering].into_iter().find(|k| k.label() == s.trim().to_lowercase() || format!("{k:?}").to_lowercase() == s.trim().to_lowercase())
    }
    /// Timing marks, as against marks about the notes themselves.
    pub fn is_timing(self) -> bool {
        matches!(self, MarkKind::Early | MarkKind::Late | MarkKind::Loose)
    }
}

/// A place in the song to listen to again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    /// Where it starts and ends in the song, seconds.
    pub t_s: f64,
    pub end_s: f64,
    pub kind: MarkKind,
    /// 0 to 1: how far off it is, for which marks to show first.
    pub weight: f32,
    /// What is wrong there, as one short sentence.
    pub text: String,
    /// Dismissed as not a fault, with the reason given ("" when none was): it is not
    /// counted, and shows only when dismissed critiques are asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<String>,
}

/// A critique the musician dismissed on a track: nothing of that sort is held against any
/// take of the track over that stretch of the song, and the reason tells the producer what
/// this part is meant to be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dismissal {
    pub t_s: f64,
    pub end_s: f64,
    pub kind: MarkKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

impl Dismissal {
    /// Whether this takes a mark of kind `k` over `a..b` seconds out of the count.
    pub fn covers(&self, k: MarkKind, a: f64, b: f64) -> bool {
        self.kind.family() == k.family() && a < self.end_s - 1e-6 && b > self.t_s + 1e-6
    }
}

impl Grade {
    /// "84 · timing 84 (6 ms late, ±11 ms, 91% tight)" for lists.
    pub fn summary(&self) -> String {
        let t = &self.timing;
        let side = if t.offset_ms.abs() < 3.0 { "on the reference".to_string() } else { format!("{:.0} ms {}", t.offset_ms.abs(), if t.offset_ms > 0.0 { "late" } else { "early" }) };
        let mut s = format!("{} · timing {} ({side}, ±{:.0} ms, {:.0}% within 25 ms)", self.score, t.score, t.spread_ms, t.tight_pct);
        if let Some(p) = &self.pitch {
            let side = if p.offset_cents.abs() < 5.0 { "in tune on the whole".to_string() } else { format!("{:.0} cents {}", p.offset_cents.abs(), if p.offset_cents > 0.0 { "sharp" } else { "flat" }) };
            s += &format!(" · pitch {} ({side}, {:.0}% within 35 cents)", p.score, p.in_tune_pct);
        }
        if let Some(n) = self.notes_alike {
            s += &format!(" · notes {n}% alike");
        }
        s
    }
}

/// The best of `grades` by score (the earliest of equals).
pub fn best(grades: &[Grade]) -> Option<&Grade> {
    grades.iter().rev().max_by_key(|g| g.score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_grade_is_the_highest_score_and_the_first_of_equals() {
        assert!(Dismissal { t_s: 4.0, end_s: 6.0, kind: MarkKind::Late, reason: String::new() }.covers(MarkKind::Loose, 5.0, 8.0));
        assert!(!Dismissal { t_s: 4.0, end_s: 6.0, kind: MarkKind::Late, reason: String::new() }.covers(MarkKind::Notes, 5.0, 8.0));
        assert!(!Dismissal { t_s: 4.0, end_s: 6.0, kind: MarkKind::Late, reason: String::new() }.covers(MarkKind::Early, 6.0, 8.0));
        assert_eq!(MarkKind::parse("Uneven"), Some(MarkKind::Loose));
        let g = |take, score| Grade { take, reference: 1, score, timing: Timing::default(), pitch: None, notes_alike: None, notes: vec![], marks: vec![] };
        assert_eq!(best(&[g(1, 70), g(2, 88), g(3, 88)]).map(|g| g.take), Some(2));
        assert!(best(&[]).is_none());
    }
}
