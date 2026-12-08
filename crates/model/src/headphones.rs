//! Headphone tunings (BASELINE › Changes › 2026-12-07: headphone tunings): a parametric EQ
//! for each pair of headphones the mix is checked on, so each one sounds as it should. A
//! tuning is heard only: it comes after the master, its meter and the listening volume, and
//! is never in a bounce. They belong to the app, not to a song, and are kept in
//! `~/.config/aquafire-studio/headphones.json`.
//!
//! A tuning reads and writes Equalizer APO's text form (the form headphone corrections are
//! published in): a preamp and a list of filters.

use crate::eq::{EQ_MAX_DB, EQ_MAX_Q, EQ_MIN_Q};
use crate::{BandKind, Eq, EqBand};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Bands in one tuning (a track's EQ has fewer: a correction curve needs more).
pub const MAX_BANDS: usize = 20;
/// Tunings kept.
pub const MAX_TUNINGS: usize = 40;

/// One pair of headphones: its name and its EQ. The EQ's level is the preamp; an EQ that is
/// off plays the headphones as they are and keeps the bands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Headphone {
    pub name: String,
    #[serde(default)]
    pub eq: Eq,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Headphones {
    #[serde(default)]
    pub list: Vec<Headphone>,
    /// The one being listened on; `None`: no tuning (speakers, or headphones as they are).
    #[serde(default)]
    pub using: Option<String>,
}

impl Headphones {
    pub fn path() -> PathBuf {
        crate::folders::config_dir().join("headphones.json")
    }

    pub fn load() -> Headphones {
        Self::load_from(&Self::path())
    }

    pub fn load_from(p: &Path) -> Headphones {
        let mut h: Headphones = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        h.list.truncate(MAX_TUNINGS);
        for x in &mut h.list {
            x.eq.bands.truncate(MAX_BANDS);
            for b in &mut x.eq.bands {
                *b = b.clamped();
            }
        }
        if h.using.as_deref().is_some_and(|n| h.find(n).is_none()) {
            h.using = None;
        }
        h
    }

    pub fn store(&self) -> Result<(), String> {
        self.store_to(&Self::path())
    }

    pub fn store_to(&self, p: &Path) -> Result<(), String> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(p, serde_json::to_string_pretty(self).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", p.display()))
    }

    /// A tuning by name (any case; part of a name will do when only one has it).
    pub fn find(&self, name: &str) -> Option<usize> {
        let want = name.trim().to_lowercase();
        if want.is_empty() {
            return None;
        }
        self.list.iter().position(|h| h.name.to_lowercase() == want).or_else(|| {
            let mut hits = self.list.iter().enumerate().filter(|(_, h)| h.name.to_lowercase().contains(&want));
            match (hits.next(), hits.next()) {
                (Some((i, _)), None) => Some(i),
                _ => None,
            }
        })
    }

    fn need(&self, name: &str) -> Result<usize, String> {
        self.find(name).ok_or_else(|| {
            if self.list.is_empty() { format!("no headphones called {name:?}: none are set up yet") } else { format!("no headphones called {name:?}: {}", self.list.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(", ")) }
        })
    }

    /// The one being listened on.
    pub fn current(&self) -> Option<&Headphone> {
        self.using.as_deref().and_then(|n| self.find(n)).map(|i| &self.list[i])
    }

    /// The EQ that is heard now: the current one's, when it is on and does something.
    pub fn heard(&self) -> Option<&Eq> {
        self.current().map(|h| &h.eq).filter(|e| e.active())
    }

    fn name_ok(&self, name: &str, but: Option<usize>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("none") {
            return Err("headphones need a name (not \"none\")".into());
        }
        if name.chars().count() > 60 {
            return Err("that name is too long (60 characters at most)".into());
        }
        if self.list.iter().enumerate().any(|(i, h)| Some(i) != but && h.name.eq_ignore_ascii_case(name)) {
            return Err(format!("there are headphones called {name:?} already"));
        }
        Ok(name.to_string())
    }

    /// New headphones with a flat EQ (or `eq`), which become the ones listened on.
    pub fn add(&mut self, name: &str, eq: Option<Eq>) -> Result<(), String> {
        let name = self.name_ok(name, None)?;
        if self.list.len() >= MAX_TUNINGS {
            return Err(format!("{MAX_TUNINGS} headphones at most"));
        }
        self.list.push(Headphone { name: name.clone(), eq: eq.unwrap_or_default() });
        self.using = Some(name);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<String, String> {
        let i = self.need(name)?;
        let gone = self.list.remove(i).name;
        if self.using.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&gone)) {
            self.using = None;
        }
        Ok(gone)
    }

    pub fn rename(&mut self, name: &str, to: &str) -> Result<(), String> {
        let i = self.need(name)?;
        let to = self.name_ok(to, Some(i))?;
        if self.using.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&self.list[i].name)) {
            self.using = Some(to.clone());
        }
        self.list[i].name = to;
        Ok(())
    }

    /// Listen on `name`; `None` or "none": no tuning.
    pub fn listen(&mut self, name: Option<&str>) -> Result<(), String> {
        self.using = match name.map(str::trim).filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("none")) {
            Some(n) => Some(self.list[self.need(n)?].name.clone()),
            None => None,
        };
        Ok(())
    }

    /// The tuning `name`, or the one listened on when no name is given.
    pub fn of_mut(&mut self, name: Option<&str>) -> Result<&mut Headphone, String> {
        let i = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => self.need(n)?,
            None => self.using.as_deref().and_then(|n| self.find(n)).ok_or("no headphones are picked: name the ones you mean")?,
        };
        Ok(&mut self.list[i])
    }
}

/// How far over full level the EQ can push a sound, dB: the highest point of its curve with
/// its level (preamp). 0 or less is safe. `curve_db` gives the bands' curve at a frequency.
pub fn headroom_db(eq: &Eq, curve_db: impl Fn(f32) -> f32) -> f32 {
    let top = (0..240).map(|i| curve_db(20.0 * 1000f32.powf(i as f32 / 239.0))).fold(f32::MIN, f32::max);
    top + eq.gain_db
}

/// Q for a bandwidth in octaves.
fn q_of_octaves(bw: f32) -> f32 {
    let p = 2f32.powf(bw);
    p.sqrt() / (p - 1.0)
}

/// An EQ from Equalizer APO text, and what in it was left out (in words, one per thing).
/// Read: `Preamp`, and `Filter` lines of kind PK (PEQ), LS/LSC, HS/HSC, LP/LPQ, HP/HPQ and NO,
/// with `Fc`, `Gain`, `Q` or `BW Oct`. Anything else is left out and said.
pub fn from_apo(text: &str) -> Result<(Eq, Vec<String>), String> {
    let mut eq = Eq::default();
    let mut left = Vec::new();
    let mut seen = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((head, rest)) = line.split_once(':') else {
            if !line.is_empty() {
                left.push(format!("not understood: {line}"));
            }
            continue;
        };
        let head = head.trim().to_lowercase();
        let words: Vec<&str> = rest.split_whitespace().collect();
        let num = |key: &str| words.iter().position(|w| w.eq_ignore_ascii_case(key)).and_then(|i| words.get(i + 1)).and_then(|v| v.replace(',', ".").parse::<f32>().ok()).filter(|v| v.is_finite());
        if head == "preamp" {
            let v = words.first().and_then(|v| v.replace(',', ".").parse::<f32>().ok()).filter(|v| v.is_finite()).ok_or_else(|| format!("the preamp is not a number: {line}"))?;
            if v.abs() > EQ_MAX_DB {
                left.push(format!("preamp {v:+.1} dB held at {:+.0} dB", v.clamp(-EQ_MAX_DB, EQ_MAX_DB)));
            }
            eq.gain_db = v.clamp(-EQ_MAX_DB, EQ_MAX_DB);
            seen = true;
        } else if head == "filter" || head.starts_with("filter ") {
            seen = true;
            let (Some(state), Some(kind)) = (words.first(), words.get(1)) else {
                left.push(format!("not understood: {line}"));
                continue;
            };
            let on = state.eq_ignore_ascii_case("on");
            let kind = kind.to_uppercase();
            if kind == "NONE" {
                continue;
            }
            let k = match kind.as_str() {
                "PK" | "PEQ" | "MODAL" => BandKind::Bell,
                "LS" | "LSC" => BandKind::LowShelf,
                "HS" | "HSC" => BandKind::HighShelf,
                "LP" | "LPQ" => BandKind::HighCut,
                "HP" | "HPQ" => BandKind::LowCut,
                "NO" => BandKind::Notch,
                other => {
                    left.push(format!("a {other} filter (not one this EQ has)"));
                    continue;
                }
            };
            let Some(hz) = num("fc") else {
                left.push(format!("a filter with no frequency: {line}"));
                continue;
            };
            let q = num("q").or_else(|| num("bw").or_else(|| num("oct")).filter(|b| *b > 0.0).map(q_of_octaves)).unwrap_or(match k {
                BandKind::Notch => EQ_MAX_Q,
                BandKind::Bell => 1.0,
                _ => 0.707,
            });
            let db = num("gain").unwrap_or(0.0);
            if eq.bands.len() >= MAX_BANDS {
                left.push(format!("a filter at {hz:.0} Hz (a tuning has {MAX_BANDS} bands at most)"));
                continue;
            }
            if k.has_gain() && db.abs() > EQ_MAX_DB {
                left.push(format!("{db:+.1} dB at {hz:.0} Hz held at {:+.0} dB", db.clamp(-EQ_MAX_DB, EQ_MAX_DB)));
            }
            if !(EQ_MIN_Q..=EQ_MAX_Q).contains(&q) {
                left.push(format!("Q {q:.2} at {hz:.0} Hz held at {:.2}", q.clamp(EQ_MIN_Q, EQ_MAX_Q)));
            }
            eq.bands.push(EqBand { kind: k, hz, db, q, on }.clamped());
        } else if head == "channel" {
            if !words.iter().all(|w| ["all", "l", "r"].contains(&w.to_lowercase().as_str())) || words.len() == 1 && !words[0].eq_ignore_ascii_case("all") {
                left.push(format!("\"{line}\": the filters after it are put on both sides"));
            }
        } else {
            left.push(format!("\"{}\" (not part of an EQ here)", head));
        }
    }
    if !seen {
        return Err("no Preamp or Filter lines: this is not Equalizer APO text".into());
    }
    Ok((eq, left))
}

/// The EQ as Equalizer APO text.
pub fn to_apo(eq: &Eq) -> String {
    let mut out = format!("Preamp: {:.1} dB\n", eq.gain_db);
    for (i, b) in eq.bands.iter().enumerate() {
        let kind = match b.kind {
            BandKind::Bell => "PK",
            BandKind::LowShelf => "LSC",
            BandKind::HighShelf => "HSC",
            BandKind::LowCut => "HPQ",
            BandKind::HighCut => "LPQ",
            BandKind::Notch => "NO",
        };
        let gain = if b.kind.has_gain() { format!(" Gain {:.1} dB", b.db) } else { String::new() };
        out.push_str(&format!("Filter {}: {} {kind} Fc {:.0} Hz{gain} Q {:.3}\n", i + 1, if b.on { "ON" } else { "OFF" }, b.hz, b.q));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equalizer_apo_text_is_read_and_written_back() {
        let text = "# a correction\nPreamp: -6.2 dB\nFilter 1: ON LSC Fc 105 Hz Gain 6.5 dB Q 0.70\nFilter 2: ON PK Fc 2400 Hz Gain -3,1 dB Q 1.41\nFilter 3: OFF PK Fc 6000 Hz Gain 2 dB BW Oct 1\nFilter 4: ON HP Fc 20 Hz\nFilter 5: ON AP Fc 900 Hz Q 1\nFilter 6: ON NONE\nGraphicEQ: 20 0; 100 1\n";
        let (eq, left) = from_apo(text).unwrap();
        assert_eq!(eq.gain_db, -6.2);
        assert_eq!(eq.bands.len(), 4);
        assert_eq!((eq.bands[0].kind, eq.bands[0].hz, eq.bands[0].db, eq.bands[0].q), (BandKind::LowShelf, 105.0, 6.5, 0.70));
        assert_eq!((eq.bands[1].kind, eq.bands[1].db), (BandKind::Bell, -3.1));
        assert!(!eq.bands[2].on && (eq.bands[2].q - 1.414).abs() < 0.01, "an octave wide is Q 1.41: {}", eq.bands[2].q);
        assert_eq!((eq.bands[3].kind, eq.bands[3].q), (BandKind::LowCut, 0.707));
        assert_eq!(left.len(), 2, "{left:?}");
        let (again, none) = from_apo(&to_apo(&eq)).unwrap();
        assert!(none.is_empty(), "{none:?}");
        assert_eq!(again.bands.len(), 4);
        for (a, b) in again.bands.iter().zip(&eq.bands) {
            assert!(a.kind == b.kind && a.on == b.on && (a.hz - b.hz).abs() < 0.5 && (a.db - b.db).abs() < 0.05 && (a.q - b.q).abs() < 0.001, "{a:?} {b:?}");
        }
        assert!(from_apo("hello\nthere").is_err());
    }

    #[test]
    fn headphones_are_added_picked_renamed_and_kept() {
        let mut h = Headphones::default();
        h.add("Open backs", None).unwrap();
        h.add("Closed", None).unwrap();
        assert!(h.add("closed", None).is_err() && h.add("none", None).is_err());
        assert_eq!(h.using.as_deref(), Some("Closed"));
        assert!(h.heard().is_none(), "a flat tuning does nothing");
        h.of_mut(None).unwrap().eq.edit("Closed", MAX_BANDS, &crate::eq::EqEdit { band: Some(1), db: Some(-4.0), ..Default::default() }).unwrap();
        assert!(h.heard().is_some());
        h.rename("clos", "Closed backs").unwrap();
        assert_eq!(h.using.as_deref(), Some("Closed backs"));
        assert!(h.listen(Some("backs")).is_err(), "two have that in their name");
        h.listen(Some("open")).unwrap();
        assert_eq!(h.current().unwrap().name, "Open backs");
        let p = std::env::temp_dir().join(format!("aquafire-headphones-{}.json", std::process::id()));
        h.store_to(&p).unwrap();
        assert_eq!(Headphones::load_from(&p), h);
        let _ = std::fs::remove_file(&p);
        h.remove("Open backs").unwrap();
        assert!(h.using.is_none() && h.list.len() == 1);
        h.listen(Some("none")).unwrap();
    }
}
