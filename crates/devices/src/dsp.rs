//! Small filters shared by the devices.

use std::f32::consts::PI;

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn gain_to_db(g: f32) -> f32 {
    20.0 * g.max(1e-9).log10()
}

/// Biquad coefficients (RBJ cookbook), normalised so a0 = 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coefs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for Coefs {
    fn default() -> Coefs {
        Coefs::IDENTITY
    }
}

impl Coefs {
    pub const IDENTITY: Coefs = Coefs { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    /// No filter, only a level change: so an EQ's level out runs (and draws) with its bands.
    pub fn gain(db: f32) -> Coefs {
        Coefs { b0: db_to_gain(db), ..Coefs::IDENTITY }
    }

    fn norm(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Coefs {
        Coefs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn w(sr: f32, f: f32) -> (f32, f32) {
        let w0 = 2.0 * PI * f.clamp(5.0, sr * 0.49) / sr;
        (w0.cos(), w0.sin())
    }

    pub fn highpass(sr: f32, f: f32, q: f32) -> Coefs {
        let (c, s) = Coefs::w(sr, f);
        let a = s / (2.0 * q);
        Coefs::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn lowpass(sr: f32, f: f32, q: f32) -> Coefs {
        let (c, s) = Coefs::w(sr, f);
        let a = s / (2.0 * q);
        Coefs::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn notch(sr: f32, f: f32, q: f32) -> Coefs {
        let (c, s) = Coefs::w(sr, f);
        let a = s / (2.0 * q);
        Coefs::norm(1.0, -2.0 * c, 1.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    /// A shelf with a chosen Q (0.71 is the plain one; higher overshoots at the corner).
    pub fn shelf_q(sr: f32, f: f32, q: f32, db: f32, high: bool) -> Coefs {
        if db.abs() < 0.01 {
            return Coefs::IDENTITY;
        }
        let (c, s) = Coefs::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / (2.0 * q);
        let k = 2.0 * a.sqrt() * al;
        if high {
            Coefs::norm(a * ((a + 1.0) + (a - 1.0) * c + k), -2.0 * a * ((a - 1.0) + (a + 1.0) * c), a * ((a + 1.0) + (a - 1.0) * c - k), (a + 1.0) - (a - 1.0) * c + k, 2.0 * ((a - 1.0) - (a + 1.0) * c), (a + 1.0) - (a - 1.0) * c - k)
        } else {
            Coefs::norm(a * ((a + 1.0) - (a - 1.0) * c + k), 2.0 * a * ((a - 1.0) - (a + 1.0) * c), a * ((a + 1.0) - (a - 1.0) * c - k), (a + 1.0) + (a - 1.0) * c + k, -2.0 * ((a - 1.0) + (a + 1.0) * c), (a + 1.0) + (a - 1.0) * c - k)
        }
    }

    /// How much the filter raises or lowers a frequency, dB.
    pub fn response_db(&self, sr: f32, f: f32) -> f32 {
        let w = 2.0 * std::f64::consts::PI * (f as f64) / sr as f64;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let (b0, b1, b2, a1, a2) = (self.b0 as f64, self.b1 as f64, self.b2 as f64, self.a1 as f64, self.a2 as f64);
        let (nr, ni) = (b0 + b1 * c1 + b2 * c2, -(b1 * s1 + b2 * s2));
        let (dr, di) = (1.0 + a1 * c1 + a2 * c2, -(a1 * s1 + a2 * s2));
        (10.0 * ((nr * nr + ni * ni).max(1e-20) / (dr * dr + di * di).max(1e-20)).log10()) as f32
    }

    pub fn peaking(sr: f32, f: f32, q: f32, db: f32) -> Coefs {
        if db.abs() < 0.01 {
            return Coefs::IDENTITY;
        }
        let (c, s) = Coefs::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / (2.0 * q);
        Coefs::norm(1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a)
    }

    /// Shelf slope 1.
    pub fn low_shelf(sr: f32, f: f32, db: f32) -> Coefs {
        if db.abs() < 0.01 {
            return Coefs::IDENTITY;
        }
        let (c, s) = Coefs::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * al;
        Coefs::norm(
            a * ((a + 1.0) - (a - 1.0) * c + sa),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - sa),
            (a + 1.0) + (a - 1.0) * c + sa,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - sa,
        )
    }

    pub fn high_shelf(sr: f32, f: f32, db: f32) -> Coefs {
        if db.abs() < 0.01 {
            return Coefs::IDENTITY;
        }
        let (c, s) = Coefs::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * al;
        Coefs::norm(
            a * ((a + 1.0) + (a - 1.0) * c + sa),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - sa),
            (a + 1.0) - (a - 1.0) * c + sa,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - sa,
        )
    }

    /// Magnitude response at `f`, for tests and the UI's EQ curve.
    pub fn magnitude(&self, sr: f32, f: f32) -> f32 {
        let w = 2.0 * PI * f / sr;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }
}

/// Transposed direct form II, so coefficients can change between blocks without blowing up.
#[derive(Debug, Clone, Copy, Default)]
pub struct Biquad {
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[inline]
    pub fn run(&mut self, c: &Coefs, x: f32) -> f32 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    pub fn process(&mut self, c: &Coefs, io: &mut [f32]) {
        if *c == Coefs::IDENTITY {
            return;
        }
        for s in io {
            *s = self.run(c, *s);
        }
    }

    pub fn reset(&mut self) {
        *self = Biquad::default();
    }
}

/// One-pole coefficient for a time constant, per sample.
pub fn one_pole(sr: f32, ms: f32) -> f32 {
    if ms <= 0.0 { 0.0 } else { (-1.0 / (ms * 0.001 * sr)).exp() }
}

/// The 5 Hz DC blocker the NAM plugin puts after a capture.
#[derive(Debug, Clone, Copy, Default)]
pub struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    pub fn process(&mut self, r: f32, io: &mut [f32]) {
        for s in io {
            let y = *s - self.x1 + r * self.y1;
            self.x1 = *s;
            self.y1 = y;
            *s = y;
        }
    }
}

pub fn dc_coef(sr: f32) -> f32 {
    1.0 - 2.0 * PI * 5.0 / sr
}

/// A gain that moves linearly across a block to its new value instead of stepping.
#[derive(Debug, Clone, Copy)]
pub struct Ramp {
    now: f32,
}

impl Ramp {
    pub fn new(v: f32) -> Ramp {
        Ramp { now: v }
    }

    /// Multiplies `io` by a ramp from the last value to `to`.
    pub fn apply(&mut self, to: f32, io: &mut [f32]) {
        let n = io.len().max(1) as f32;
        let step = (to - self.now) / n;
        if step == 0.0 {
            if self.now != 1.0 {
                for s in io.iter_mut() {
                    *s *= to;
                }
            }
        } else {
            let mut g = self.now;
            for s in io.iter_mut() {
                g += step;
                *s *= g;
            }
        }
        self.now = to;
    }

    pub fn value(&self) -> f32 {
        self.now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_have_the_expected_response() {
        let sr = 48_000.0;
        let hp = Coefs::highpass(sr, 700.0, 0.707);
        assert!(hp.magnitude(sr, 70.0) < 0.02);
        assert!((hp.magnitude(sr, 7000.0) - 1.0).abs() < 0.02);
        let pk = Coefs::peaking(sr, 720.0, 0.8, 6.0);
        assert!((gain_to_db(pk.magnitude(sr, 720.0)) - 6.0).abs() < 0.1);
        assert!(gain_to_db(pk.magnitude(sr, 20.0)).abs() < 0.2);
        let ls = Coefs::low_shelf(sr, 120.0, -4.0);
        assert!((gain_to_db(ls.magnitude(sr, 20.0)) + 4.0).abs() < 0.3);
        assert!(gain_to_db(ls.magnitude(sr, 5000.0)).abs() < 0.1);
        let hs = Coefs::high_shelf(sr, 3200.0, 5.0);
        assert!((gain_to_db(hs.magnitude(sr, 15000.0)) - 5.0).abs() < 0.5);
        // The biquad realises the coefficients: a 70 Hz sine through the high-pass mostly vanishes.
        let mut b = Biquad::default();
        let mut peak = 0f32;
        for i in 0..48_000 {
            let y = b.run(&hp, (2.0 * PI * 70.0 * i as f32 / sr).sin());
            if i > 24_000 {
                peak = peak.max(y.abs());
            }
        }
        assert!(peak < 0.02, "{peak}");
    }

    #[test]
    fn dc_blocker_removes_offset() {
        let mut d = DcBlock::default();
        let mut buf = vec![0.5f32; 48_000];
        d.process(dc_coef(48_000.0), &mut buf);
        assert!(buf[47_999].abs() < 1e-3);
    }
}

/// A track's parametric EQ as filters, one per band that changes the sound.
pub fn eq_coefs(eq: &aquafire_studio_model::Eq, sr: f32) -> Vec<Coefs> {
    let mut out: Vec<Coefs> = eq.active_bands().map(|b| band_coefs(b, sr)).collect();
    if eq.on && eq.has_gain() {
        out.push(Coefs::gain(eq.gain_db));
    }
    out
}

/// The filter one band is.
pub fn band_coefs(b: &aquafire_studio_model::EqBand, sr: f32) -> Coefs {
    use aquafire_studio_model::BandKind as K;
    match b.kind {
        K::LowCut => Coefs::highpass(sr, b.hz, b.q),
        K::HighCut => Coefs::lowpass(sr, b.hz, b.q),
        K::Bell => Coefs::peaking(sr, b.hz, b.q, b.db),
        K::Notch => Coefs::notch(sr, b.hz, b.q),
        K::LowShelf => Coefs::shelf_q(sr, b.hz, b.q, b.db, false),
        K::HighShelf => Coefs::shelf_q(sr, b.hz, b.q, b.db, true),
    }
}

/// Runs a whole channel through the filters in place.
pub fn eq_run(coefs: &[Coefs], io: &mut [f32]) {
    for c in coefs {
        Biquad::default().process(c, io);
    }
}

#[cfg(test)]
mod eq_tests {
    use super::*;
    use aquafire_studio_model::{BandKind, Eq, EqBand};

    #[test]
    fn a_tone_from_before_its_eq_was_parametric_sounds_the_same() {
        let sr = 48_000.0;
        let old = r#"{"eq":{"low_cut_hz":110.0,"bass_db":9.0,"mid_db":2.0,"mid_hz":900.0,"treble_db":-3.0,"high_cut_hz":7000.0}}"#;
        let tone: aquafire_studio_model::tone::Tone = serde_json::from_str(old).unwrap();
        let was = [Coefs::highpass(sr, 110.0, 0.707), Coefs::low_shelf(sr, 120.0, 9.0), Coefs::peaking(sr, 900.0, 0.8, 2.0), Coefs::high_shelf(sr, 3200.0, -3.0), Coefs::lowpass(sr, 7000.0, 0.707)];
        let now = eq_coefs(&tone.eq, sr);
        assert_eq!(now.len(), 5);
        for hz in [30.0, 80.0, 120.0, 400.0, 900.0, 2500.0, 5000.0, 9000.0, 15_000.0] {
            let (a, b): (f32, f32) = (was.iter().map(|c| c.response_db(sr, hz)).sum(), now.iter().map(|c| c.response_db(sr, hz)).sum());
            assert!((a - b).abs() < 0.001, "{hz} Hz: {a} dB before, {b} dB now");
        }
    }

    #[test]
    fn an_eqs_level_turns_the_whole_of_it_down() {
        let sr = 48_000.0;
        let eq = Eq { on: true, bands: vec![EqBand::new(BandKind::Bell, 1000.0, 6.0)], gain_db: -4.0 };
        let flat = Eq { gain_db: 0.0, ..eq.clone() };
        let at = |e: &Eq, hz: f32| eq_coefs(e, sr).iter().map(|c| c.response_db(sr, hz)).sum::<f32>();
        for hz in [60.0, 1000.0, 8000.0] {
            assert!((at(&eq, hz) - at(&flat, hz) + 4.0).abs() < 0.001);
        }
        let mut x = vec![0.5f32; 64];
        eq_run(&eq_coefs(&Eq { on: true, bands: Vec::new(), gain_db: -6.0 }, sr), &mut x);
        assert!((x[40] - 0.5 * db_to_gain(-6.0)).abs() < 1e-6);
        // Off, or at 0, it is not there.
        assert!(eq_coefs(&Eq { on: false, ..eq.clone() }, sr).is_empty());
        assert!(!Eq { on: true, bands: Vec::new(), gain_db: 0.0 }.active());
    }

    fn level_db(x: &[f32]) -> f32 {
        gain_to_db((x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt() * std::f32::consts::SQRT_2)
    }

    fn sine(hz: f32) -> Vec<f32> {
        (0..48_000).map(|i| (2.0 * PI * hz * i as f32 / 48_000.0).sin()).collect()
    }

    #[test]
    fn each_kind_of_band_does_what_it_says() {
        let sr = 48_000.0;
        let eq = |b: EqBand| Eq { on: true, bands: vec![b], gain_db: 0.0 };
        let at = |e: &Eq, hz: f32| eq_coefs(e, sr).iter().map(|c| c.response_db(sr, hz)).sum::<f32>();
        let bell = eq(EqBand { q: 2.0, ..EqBand::new(BandKind::Bell, 1000.0, 6.0) });
        assert!((at(&bell, 1000.0) - 6.0).abs() < 0.05 && at(&bell, 100.0).abs() < 0.3 && at(&bell, 10_000.0).abs() < 0.3);
        let ls = eq(EqBand::new(BandKind::LowShelf, 200.0, -8.0));
        assert!((at(&ls, 30.0) + 8.0).abs() < 0.3 && at(&ls, 5000.0).abs() < 0.1);
        let hs = eq(EqBand::new(BandKind::HighShelf, 4000.0, 5.0));
        assert!((at(&hs, 18_000.0) - 5.0).abs() < 0.3 && at(&hs, 200.0).abs() < 0.1);
        let lc = eq(EqBand::new(BandKind::LowCut, 100.0, 0.0));
        assert!(at(&lc, 25.0) < -22.0 && at(&lc, 1000.0).abs() < 0.1);
        let hc = eq(EqBand::new(BandKind::HighCut, 5000.0, 0.0));
        assert!(at(&hc, 20_000.0) < -20.0 && at(&hc, 500.0).abs() < 0.1);
        let no = eq(EqBand { q: 8.0, ..EqBand::new(BandKind::Notch, 60.0, 0.0) });
        assert!(at(&no, 60.0) < -40.0 && at(&no, 120.0).abs() < 0.5);
        // What the curve says is what the filter does to sound.
        let mut x = sine(1000.0);
        eq_run(&eq_coefs(&bell, sr), &mut x);
        assert!((level_db(&x[4800..]) - 6.0).abs() < 0.1);
        // Off, or flat: no filters at all.
        assert!(eq_coefs(&Eq { on: false, ..bell.clone() }, sr).is_empty());
    }
}
