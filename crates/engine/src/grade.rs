//! Grading takes against a reference stem (BASELINE › Producer): which stem a recorded
//! track is measured against, grading its takes, and dismissing critiques that are not
//! faults. The measuring itself is `aquafire_studio_analysis::grade`.

use crate::{Engine, Error, an, fmt_bar, project};
use aquafire_studio_model::{Dismissal, Grade, MarkKind, Song, Source, Take, Track, grade};

/// The most marks a reply lists for one take: the heaviest.
const SAID: usize = 8;

impl Engine {
    fn graded_track(s: &Song, track: &str) -> Result<u32, Error> {
        let id = Self::find_track(s, track)?;
        let t = s.track(id).unwrap();
        if t.source != Source::Recorded || t.is_midi() {
            return Err(Error::Invalid(format!("{} is not a recorded audio track: takes are what is graded", t.name)));
        }
        Ok(id)
    }

    /// The stem `t` is graded against: the one it is linked to, or the only stem of its kind.
    fn reference_of(&self, s: &Song, t: &Track) -> Result<u32, Error> {
        if let Some(r) = t.reference.filter(|r| self.audio.contains_key(r) && s.track(*r).is_some()) {
            return Ok(r);
        }
        let like: Vec<&Track> = s.tracks.iter().filter(|o| o.source == Source::Stem && o.role == t.role && self.audio.contains_key(&o.id)).collect();
        match like[..] {
            [one] => Ok(one.id),
            _ => {
                let stems: Vec<&str> = s.tracks.iter().filter(|o| o.source == Source::Stem && self.audio.contains_key(&o.id)).map(|o| o.name.as_str()).collect();
                Err(Error::Invalid(format!("{} has no reference yet: link it to the stem it replaces (set_reference). Stems: {}", t.name, stems.join(", "))))
            }
        }
    }

    pub(crate) fn set_reference(&mut self, track: &str, to: Option<&str>) -> Result<String, Error> {
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let id = Self::graded_track(&s, track)?;
        let reference = match to {
            None => None,
            Some(name) => {
                let r = Self::find_track(&s, name)?;
                if r == id || !self.audio.contains_key(&r) {
                    return Err(Error::Invalid(format!("{} has no audio of its own to measure against: pick a stem", self.track_name(r))));
                }
                Some(r)
            }
        };
        self.edit(|song| {
            song.track_mut(id).unwrap().reference = reference;
            Ok(())
        })?;
        Ok(match reference {
            Some(r) => format!("{} is measured against {}", self.track_name(id), self.track_name(r)),
            None => format!("{} has no reference", self.track_name(id)),
        })
    }

    fn mono_file(&self, rel: &std::path::Path) -> Result<(Vec<f32>, u32), Error> {
        let dir = self.song_dir.as_ref().ok_or(Error::NoSong)?;
        let a = project::read_wav(&dir.join(rel))?;
        Ok((an::to_mono(&a.channels), a.sample_rate))
    }

    fn grade_take(&self, s: &Song, t: &Track, k: &Take, reference: u32) -> Result<Grade, Error> {
        let (take, rate) = match self.takes.get(&(t.id, k.id)) {
            Some(a) => (an::to_mono(&a.channels), a.sample_rate),
            None => self.mono_file(&k.file)?,
        };
        if rate != s.sample_rate {
            return Err(Error::Invalid(format!("take {} is at {rate} Hz and the song at {} Hz", k.number, s.sample_rate)));
        }
        // A guitar's clean signal, where it was kept: its timing is read from that.
        let clean = k.di.as_ref().and_then(|di| self.mono_file(di).ok()).filter(|(_, r)| *r == rate).map(|(x, _)| x);
        let heard = self.played_mono(s, reference, k.start_s, take.len() as f64 / rate as f64);
        let ignore: Vec<(f64, f64, MarkKind)> = t.dismissed.iter().map(|d| (d.t_s, d.end_s, d.kind)).collect();
        let mut g = an::grade::grade(&an::grade::Input { reference: &heard, take: &take, clean: clean.as_deref(), sample_rate: rate, start_s: k.start_s, bar1_s: s.bar1_offset_s, bar_s: s.bar_s(), beats_per_bar: s.beats_per_bar, voice: t.is_voice(), ignore: &ignore });
        g.take = k.id;
        g.reference = reference;
        for m in &mut g.marks {
            m.dismissed = t.dismissed.iter().find(|d| d.covers(m.kind, m.t_s, m.end_s)).map(|d| d.reason.clone());
        }
        Ok(g)
    }

    /// Grades `takes` of track `id` and keeps the grades on the track.
    fn grade_and_keep(&mut self, id: u32, takes: &[Take]) -> Result<u32, Error> {
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let t = s.track(id).unwrap();
        let reference = self.reference_of(&s, t)?;
        let grades: Vec<Grade> = takes.iter().map(|k| self.grade_take(&s, t, k, reference)).collect::<Result<_, _>>()?;
        self.edit(|song| {
            let t = song.track_mut(id).unwrap();
            t.reference = Some(reference);
            t.grades.retain(|g| !grades.iter().any(|n| n.take == g.take) && t.takes.iter().any(|k| k.id == g.take));
            t.grades.extend(grades);
            t.grades.sort_by_key(|g| g.take);
            Ok(())
        })?;
        Ok(reference)
    }

    fn said(&self, s: &Song, t: &Track, g: &Grade) -> String {
        let number = t.take(g.take).map(|k| k.number).unwrap_or(0);
        let mut out = format!("take {number}: {}\n", g.summary());
        for n in &g.notes {
            out += &format!("  - {n}\n");
        }
        let mut open: Vec<_> = g.marks.iter().filter(|m| m.dismissed.is_none()).collect();
        let (all, gone) = (open.len(), g.marks.len() - open.len());
        open.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        open.truncate(SAID);
        open.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
        if all > 0 {
            out += &format!("  marks ({all}{}{}):\n", if all > open.len() { format!(", the {} heaviest", open.len()) } else { String::new() }, if gone > 0 { format!("; {gone} dismissed") } else { String::new() });
        }
        for m in open {
            out += &format!("    bar {} [{}] {}\n", fmt_bar(s.s_to_bar(m.t_s).floor()), m.kind.label(), m.text);
        }
        out
    }

    pub(crate) fn grade_track(&mut self, track: &str, take: Option<u32>) -> Result<String, Error> {
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let id = Self::graded_track(&s, track)?;
        let t = s.track(id).unwrap();
        let takes: Vec<Take> = match take {
            Some(n) => vec![t.takes.iter().find(|k| k.number == n).cloned().ok_or_else(|| Error::Invalid(format!("{} has no take {n}", t.name)))?],
            None => t.takes.clone(),
        };
        if takes.is_empty() {
            return Err(Error::Invalid(format!("{} has no takes yet: record one first", t.name)));
        }
        let reference = self.grade_and_keep(id, &takes)?;
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let t = s.track(id).unwrap();
        let what = if t.is_voice() { "timing and pitch" } else { "timing, with the notes compared (your own reading of the part is not held against you)" };
        let mut out = format!("{} against {}: {what}. Scores are out of 100.\n", t.name, self.track_name(reference));
        for k in &takes {
            if let Some(g) = t.grade(k.id) {
                out += &self.said(&s, t, g);
            }
        }
        // The best of each recording run (the passes of one loop cover the same bars).
        let mut groups: Vec<u32> = t.takes.iter().filter(|k| t.grade(k.id).is_some()).map(|k| k.group).collect();
        groups.dedup();
        for group in groups {
            let of: Vec<Grade> = t.group(group).filter_map(|k| t.grade(k.id).cloned()).collect();
            if of.len() > 1 && let Some(b) = grade::best(&of) {
                let k = t.take(b.take).unwrap();
                out += &format!("Best of the {} takes over bars {} to {}: take {} ({}).\n", of.len(), fmt_bar(s.s_to_bar(k.start_s).floor()), fmt_bar(s.s_to_bar(k.end_s()).floor()), k.number, b.score);
            }
        }
        if !t.dismissed.is_empty() {
            out += "Dismissed on this track (not held against any take):\n";
            for d in &t.dismissed {
                out += &format!("  bars {} to {} [{}]{}\n", fmt_bar(s.s_to_bar(d.t_s).floor()), fmt_bar(s.s_to_bar(d.end_s - 1e-6).floor()), d.kind.label(), if d.reason.is_empty() { String::new() } else { format!(": {}", d.reason) });
            }
        }
        Ok(out.trim_end().to_string())
    }

    pub(crate) fn dismiss_mark(&mut self, track: &str, bar: f64, kind: Option<&str>, reason: Option<&str>, restore: bool) -> Result<String, Error> {
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let id = Self::graded_track(&s, track)?;
        let t = s.track(id).unwrap();
        let kind = match kind {
            Some(k) => Some(MarkKind::parse(k).ok_or_else(|| Error::Invalid(format!("no kind of mark called {k:?}: early, late, uneven, missed, notes, sharp, flat or pitch")))?),
            None => None,
        };
        let at = s.bar_to_s(bar) + 1e-3;
        let reason = reason.unwrap_or_default().trim().to_string();
        let said;
        if restore {
            let gone = t.dismissed.iter().filter(|d| d.t_s <= at && at < d.end_s && kind.is_none_or(|k| k.family() == d.kind.family())).count();
            if gone == 0 {
                return Err(Error::Invalid(format!("nothing is dismissed on {} at bar {}", t.name, fmt_bar(bar))));
            }
            self.edit(|song| {
                song.track_mut(id).unwrap().dismissed.retain(|d| !(d.t_s <= at && at < d.end_s && kind.is_none_or(|k| k.family() == d.kind.family())));
                Ok(())
            })?;
            said = format!("{}: {gone} dismissed critique{} at bar {} counted again", t.name, if gone == 1 { "" } else { "s" }, fmt_bar(bar));
        } else {
            let mut found: Vec<Dismissal> = Vec::new();
            for m in t.grades.iter().flat_map(|g| &g.marks).filter(|m| m.dismissed.is_none() && m.t_s <= at && at < m.end_s && kind.is_none_or(|k| k == m.kind)) {
                if !found.iter().any(|d| d.covers(m.kind, m.t_s, m.end_s)) {
                    found.push(Dismissal { t_s: m.t_s, end_s: m.end_s, kind: m.kind, reason: reason.clone() });
                }
            }
            if found.is_empty() {
                return Err(Error::Invalid(format!("{} has no open mark at bar {}{}", t.name, fmt_bar(bar), kind.map(|k| format!(" of kind {}", k.label())).unwrap_or_default())));
            }
            let kinds: Vec<&str> = found.iter().map(|d| d.kind.label()).collect();
            said = format!("{}: dismissed at bar {} ({}){}", t.name, fmt_bar(bar), kinds.join(", "), if reason.is_empty() { String::new() } else { format!(": {reason}") });
            self.edit(|song| {
                song.track_mut(id).unwrap().dismissed.extend(found);
                Ok(())
            })?;
        }
        // The scores leave the dismissed stretches out: measure the graded takes again.
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let t = s.track(id).unwrap();
        let graded: Vec<Take> = t.takes.iter().filter(|k| t.grade(k.id).is_some()).cloned().collect();
        if !graded.is_empty() {
            self.grade_and_keep(id, &graded)?;
        }
        Ok(said)
    }
}
