//! What a track's channel strip does besides its fader, pan, tape and EQ: volume rides (the
//! level changing through the song), a compressor, and how much of the track goes to the
//! song's reverb.

use crate::{Compressor, ReverbKind};
use serde::{Deserialize, Serialize};

/// A ride at or under this is silence.
pub const RIDE_OFF_DB: f32 = -60.0;
pub const RIDE_MAX_DB: f32 = 12.0;

/// The most a send ride adds to the send, and the least (the send shut), dB.
pub const SEND_RIDE_MAX_DB: f32 = 24.0;

/// One point of a volume ride: the level at a time, on top of the track's fader. Between two
/// points the level moves in a straight line (in dB); before the first and after the last it
/// stays where that point puts it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Ride {
    pub t_s: f64,
    pub db: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Strip {
    /// In time order, no two at the same time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rides: Vec<Ride>,
    /// After the EQ, before the fader.
    #[serde(default, skip_serializing_if = "comp_unset")]
    pub comp: Compressor,
    /// How much of the track (after its compressor) goes to the song's reverb, dB; `None`
    /// is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_db: Option<f32>,
    /// The send changing through the song (a reverb swell): dB on top of `send_db` at each
    /// time, a straight line between points and held outside them, as the volume rides are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub send_rides: Vec<Ride>,
    /// How wide the track is made, 0 (as it is) to 1: its sides are turned up and a mono
    /// sound is given some, in a way that adds up to the same sound in mono.
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub spread: f32,
    /// Repeats of the track in time with the song (after its compressor, before the spread
    /// and the reverb send); `None` is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub echo: Option<Echo>,
    /// Turns the track's "s" and "sh" sounds down (after its compressor, before the echo);
    /// `None` is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deess: Option<DeEss>,
    /// Turns the track down while it is quiet (before its compressor), so the room and
    /// hiss between phrases are not brought up with the singing; `None` is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<Gate>,
}

/// A gate: under `threshold_db` the track is turned down, two dB for each dB it is under,
/// by `range_db` at most, so a quiet word end fades instead of being cut.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gate {
    /// Peak level under which it starts, dBFS (-80 to -10).
    pub threshold_db: f32,
    /// The most it turns down, dB (3 to 40).
    pub range_db: f32,
}

impl Default for Gate {
    fn default() -> Gate {
        Gate { threshold_db: -45.0, range_db: 15.0 }
    }
}

impl Gate {
    pub fn clamped(mut self) -> Gate {
        let d = Gate::default();
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.threshold_db = ok(self.threshold_db, d.threshold_db).clamp(-80.0, -10.0);
        self.range_db = ok(self.range_db, d.range_db).clamp(3.0, 40.0);
        self
    }
}

/// A de-esser: only the top of the sound is turned down, and only while it is most of the
/// sound, as in an "s"; so it does not depend on how loud the track is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeEss {
    /// Where the top starts, Hz (3000 to 10000).
    pub freq_hz: f32,
    /// The most it is turned down, dB (1 to 18).
    pub amount_db: f32,
}

impl Default for DeEss {
    fn default() -> DeEss {
        DeEss { freq_hz: 6000.0, amount_db: 8.0 }
    }
}

impl DeEss {
    pub fn clamped(mut self) -> DeEss {
        let d = DeEss::default();
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.freq_hz = ok(self.freq_hz, d.freq_hz).clamp(3000.0, 10_000.0);
        self.amount_db = ok(self.amount_db, d.amount_db).clamp(1.0, 18.0);
        self
    }
}

/// A track's echo: one voice in the middle, repeating in time with the song.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Echo {
    /// The time between repeats, beats (0.5 = an eighth, 0.75 = a dotted eighth).
    pub beats: f64,
    /// How much of each repeat makes the next, 0 (one repeat) to 0.9.
    pub feedback: f32,
    /// The first repeat's level beside the track, dB (−40 to 0).
    pub level_db: f32,
    /// The repeats get darker above this, Hz.
    pub high_cut_hz: f32,
    /// The repeats go from side to side (left first) instead of down the middle.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stereo: bool,
}

impl Default for Echo {
    fn default() -> Echo {
        Echo { beats: 0.5, feedback: 0.3, level_db: -14.0, high_cut_hz: 4000.0, stereo: false }
    }
}

impl Echo {
    pub fn clamped(mut self) -> Echo {
        let d = Echo::default();
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.beats = if self.beats.is_finite() { self.beats.clamp(0.0625, 4.0) } else { d.beats };
        self.feedback = ok(self.feedback, d.feedback).clamp(0.0, 0.9);
        self.level_db = ok(self.level_db, d.level_db).clamp(-40.0, 0.0);
        self.high_cut_hz = ok(self.high_cut_hz, d.high_cut_hz).clamp(500.0, 16_000.0);
        self
    }

    /// The time between repeats as a note value, when it is one.
    pub fn note(&self) -> String {
        match (self.beats * 10000.0).round() as i64 {
            2500 => "1/16".into(),
            3333 => "1/8 triplet".into(),
            3750 => "dotted 1/16".into(),
            5000 => "1/8".into(),
            6667 => "1/4 triplet".into(),
            7500 => "dotted 1/8".into(),
            10000 => "1/4".into(),
            15000 => "dotted 1/4".into(),
            20000 => "1/2".into(),
            _ => format!("{:.2} beats", self.beats),
        }
    }
}

fn comp_unset(c: &Compressor) -> bool {
    *c == Compressor::default()
}

impl Strip {
    pub fn is_unset(&self) -> bool {
        *self == Strip::default()
    }

    /// Puts the rides in order, in range and one to a time.
    pub fn tidy(&mut self) {
        self.rides.retain(|r| r.t_s.is_finite() && r.db.is_finite());
        for r in &mut self.rides {
            r.t_s = r.t_s.max(0.0);
            r.db = r.db.clamp(RIDE_OFF_DB, RIDE_MAX_DB);
        }
        self.rides.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
        // Of two at one time the later written wins.
        let mut out: Vec<Ride> = Vec::with_capacity(self.rides.len());
        for r in self.rides.drain(..) {
            match out.last_mut() {
                Some(l) if (l.t_s - r.t_s).abs() < 1e-4 => *l = r,
                _ => out.push(r),
            }
        }
        self.rides = out;
        self.send_rides.retain(|r| r.t_s.is_finite() && r.db.is_finite());
        for r in &mut self.send_rides {
            r.t_s = r.t_s.max(0.0);
            r.db = r.db.clamp(RIDE_OFF_DB, SEND_RIDE_MAX_DB);
        }
        self.send_rides.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
        self.send_rides.dedup_by(|b, a| (a.t_s - b.t_s).abs() < 1e-4 && {
            *a = *b;
            true
        });
        self.send_db = self.send_db.filter(|v| v.is_finite()).map(|v| v.clamp(-40.0, 6.0));
        self.echo = self.echo.map(Echo::clamped);
        self.deess = self.deess.map(DeEss::clamped);
        self.gate = self.gate.map(Gate::clamped);
        self.spread = if self.spread.is_finite() { self.spread.clamp(0.0, 1.0) } else { 0.0 };
    }

    /// The ride's level at `t_s`, dB (0 with no rides).
    pub fn ride_db(&self, t_s: f64) -> f32 {
        Self::line_db(&self.rides, t_s)
    }

    /// What the send rides add to the send at `t_s`, dB (0 with none).
    pub fn send_ride_db(&self, t_s: f64) -> f32 {
        Self::line_db(&self.send_rides, t_s)
    }

    fn line_db(r: &[Ride], t_s: f64) -> f32 {
        let i = r.partition_point(|p| p.t_s <= t_s);
        match (i.checked_sub(1).map(|k| r[k]), r.get(i)) {
            (None, None) => 0.0,
            (Some(a), None) => a.db,
            (None, Some(b)) => b.db,
            (Some(a), Some(b)) => a.db + (b.db - a.db) * ((t_s - a.t_s) / (b.t_s - a.t_s).max(1e-9)) as f32,
        }
    }

    /// Puts a straight ride from `a` to `b` (seconds, dB) in place of what was between them,
    /// keeping the level outside as it was.
    pub fn ride(&mut self, a: Ride, b: Ride) {
        Self::put(&mut self.rides, a, b);
        self.tidy();
    }

    /// The same for the send: a swell from `a` to `b`.
    pub fn ride_send(&mut self, a: Ride, b: Ride) {
        Self::put(&mut self.send_rides, a, b);
        self.tidy();
    }

    fn put(rides: &mut Vec<Ride>, a: Ride, b: Ride) {
        let (before, after) = (Self::line_db(rides, a.t_s), Self::line_db(rides, b.t_s));
        let had = !rides.is_empty();
        rides.retain(|r| r.t_s < a.t_s - 1e-4 || r.t_s > b.t_s + 1e-4);
        // Hold the level there was just outside, so only the stretch between changes.
        const EDGE: f64 = 0.002;
        if a.t_s > EDGE && (had || before != a.db) && (before - a.db).abs() > 0.01 {
            rides.push(Ride { t_s: a.t_s - EDGE, db: before });
        }
        rides.push(a);
        rides.push(b);
        if had && (after - b.db).abs() > 0.01 {
            rides.push(Ride { t_s: b.t_s + EDGE, db: after });
        }
    }

    /// Time `len_s` put in at `at_s`: later points move later.
    pub fn insert_time(&mut self, at_s: f64, len_s: f64) {
        self.rides.iter_mut().chain(&mut self.send_rides).filter(|r| r.t_s >= at_s - 1e-6).for_each(|r| r.t_s += len_s);
    }

    /// `a..b` taken out: points inside go, later ones move earlier.
    pub fn remove_time(&mut self, a: f64, b: f64) {
        for rides in [&mut self.rides, &mut self.send_rides] {
            rides.retain(|r| !(r.t_s >= a - 1e-6 && r.t_s < b - 1e-6));
            rides.iter_mut().filter(|r| r.t_s >= b - 1e-6).for_each(|r| r.t_s -= b - a);
        }
        self.tidy();
    }

    pub fn summary(&self) -> String {
        match self.rides.len() {
            0 => "no rides".into(),
            n => format!("{n} ride point{}", if n == 1 { "" } else { "s" }),
        }
    }
}

/// The song's one reverb: every track sends to it by its own amount, so they sit in the same
/// space. The same reverb the drum kit has.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reverb {
    pub kind: ReverbKind,
    /// How long the tail rings, seconds (0.2 to 8; Gated: how long the gate stays open).
    pub decay_s: f32,
    /// The gap before the reverb starts, ms (0 to 120): more keeps the track up front.
    pub predelay_ms: f32,
    /// 0 dark … 1 bright.
    pub tone: f32,
    /// The whole reverb's level, dB (−24 to +12).
    pub level_db: f32,
}

impl Default for Reverb {
    fn default() -> Reverb {
        Reverb { kind: ReverbKind::Hall, decay_s: 2.2, predelay_ms: 25.0, tone: 0.5, level_db: 0.0 }
    }
}

impl Reverb {
    pub fn is_unset(&self) -> bool {
        *self == Reverb::default()
    }

    pub fn clamped(mut self) -> Reverb {
        let d = Reverb::default();
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.decay_s = ok(self.decay_s, d.decay_s).clamp(0.2, 8.0);
        self.predelay_ms = ok(self.predelay_ms, d.predelay_ms).clamp(0.0, 120.0);
        self.tone = ok(self.tone, d.tone).clamp(0.0, 1.0);
        self.level_db = ok(self.level_db, 0.0).clamp(-24.0, 12.0);
        self
    }

    /// A number that changes whenever the reverb's sound does.
    pub fn sound_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.kind.index().hash(&mut h);
        for v in [self.decay_s, self.predelay_ms, self.tone, self.level_db] {
            v.to_bits().hash(&mut h);
        }
        h.finish()
    }

    pub fn summary(&self) -> String {
        format!("{}, {:.1} s, pre-delay {:.0} ms, tone {:.0}%, {:+.1} dB", self.kind.label(), self.decay_s, self.predelay_ms, self.tone * 100.0, self.level_db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ride_moves_in_a_straight_line_between_its_points_and_holds_outside() {
        let mut s = Strip::default();
        assert_eq!(s.ride_db(3.0), 0.0);
        // A send ride is its own line: a swell at the end, the rest as it was.
        s.ride_send(Ride { t_s: 4.0, db: 0.0 }, Ride { t_s: 6.0, db: 12.0 });
        assert_eq!((s.send_ride_db(1.0), s.send_ride_db(5.0), s.send_ride_db(9.0), s.ride_db(5.0)), (0.0, 6.0, 12.0, 0.0));
        s.send_rides.clear();
        s.rides = vec![Ride { t_s: 10.0, db: 0.0 }, Ride { t_s: 20.0, db: -12.0 }];
        assert_eq!((s.ride_db(0.0), s.ride_db(10.0), s.ride_db(15.0), s.ride_db(20.0), s.ride_db(99.0)), (0.0, 0.0, -6.0, -12.0, -12.0));
    }

    #[test]
    fn a_ride_put_on_part_of_a_track_leaves_the_rest_as_it_was() {
        let mut s = Strip::default();
        // A dip in the middle: the track is back at its level after it.
        s.ride(Ride { t_s: 10.0, db: -6.0 }, Ride { t_s: 20.0, db: -6.0 });
        assert_eq!(s.ride_db(5.0), 0.0);
        assert_eq!(s.ride_db(15.0), -6.0);
        // The first ride of a track holds to the end (a fade out stays out).
        assert_eq!(s.ride_db(30.0), -6.0);
        let mut s = Strip { rides: vec![Ride { t_s: 0.0, db: -3.0 }], ..Default::default() };
        s.ride(Ride { t_s: 10.0, db: 0.0 }, Ride { t_s: 20.0, db: 0.0 });
        assert_eq!((s.ride_db(5.0), s.ride_db(15.0), s.ride_db(25.0)), (-3.0, 0.0, -3.0));
        assert!(s.rides.windows(2).all(|w| w[0].t_s < w[1].t_s));
    }

    #[test]
    fn rides_move_with_time_put_in_and_taken_out() {
        let mut s = Strip { rides: vec![Ride { t_s: 5.0, db: 0.0 }, Ride { t_s: 12.0, db: -3.0 }, Ride { t_s: 30.0, db: -9.0 }], ..Default::default() };
        s.insert_time(10.0, 4.0);
        assert_eq!(s.rides.iter().map(|r| r.t_s).collect::<Vec<_>>(), [5.0, 16.0, 34.0]);
        s.remove_time(10.0, 20.0);
        assert_eq!(s.rides.iter().map(|r| r.t_s).collect::<Vec<_>>(), [5.0, 24.0]);
        s.rides.push(Ride { t_s: 1.0, db: 99.0 });
        s.tidy();
        assert_eq!((s.rides[0].t_s, s.rides[0].db), (1.0, RIDE_MAX_DB));
    }
}
