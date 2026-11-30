//! The knob (BASELINE › Styling › Controls): a dark body in a ring of ticks, with the value as
//! an arc and a pointer in the knob's colour.

use eframe::egui::{self, Color32, Pos2, Shape, Stroke, Vec2};

use crate::theme::{Theme, mix};

/// The knob at `c` in a cell whose usable radius is `r`. `frac` is where it is turned to,
/// 0..1; a range spanning zero lights its arc from `zero`.
#[allow(clippy::too_many_arguments)]
pub fn draw(p: &egui::Painter, t: &Theme, c: Pos2, r: f32, frac: f32, zero: Option<f32>, color: Color32, hot: bool) {
    // A 100-unit grid: the ring 49, ticks 41–46, the arc 34, the body 29.
    let u = (r + 6.0) / 50.0;
    let dir = |deg: f32| Vec2::new(deg.to_radians().cos(), deg.to_radians().sin());
    let down = |q: Pos2, rad: f32| ((q.y - c.y) / rad * 0.5 + 0.5).clamp(0.0, 1.0);
    p.circle_filled(c + Vec2::new(0.0, 2.0 * u), 49.0 * u, Color32::from_black_alpha(70));
    p.add(crate::tone::disc(c, 49.0 * u, |q| mix(t.c2, t.c0, down(q, 49.0 * u))));
    for i in 0..=10 {
        let d = dir(135.0 + 27.0 * i as f32);
        let ink = if i % 5 == 0 { t.text } else { mix(t.dim, t.c0, 0.35) };
        p.line_segment([c + d * 41.0 * u, c + d * 46.0 * u], Stroke::new(1.6 * u, ink));
    }
    p.circle_stroke(c, 34.0 * u, Stroke::new(5.5 * u, mix(t.c0, Color32::BLACK, 0.4)));
    let from = zero.unwrap_or(0.0);
    if (frac - from).abs() > 0.005 {
        let (a0, a1) = (135.0 + 270.0 * from, 135.0 + 270.0 * frac);
        let arc: Vec<Pos2> = (0..=48).map(|i| c + dir(a0 + (a1 - a0) * i as f32 / 48.0) * 34.0 * u).collect();
        p.add(Shape::line(arc.clone(), Stroke::new(8.0 * u, color.gamma_multiply(0.16))));
        p.add(Shape::line(arc, Stroke::new(3.6 * u, color)));
    }
    p.circle_filled(c + Vec2::new(0.0, 2.5 * u), 29.5 * u, Color32::from_black_alpha(120));
    let top = if hot { mix(t.c1, Color32::WHITE, 0.10) } else { mix(t.c1, Color32::WHITE, 0.03) };
    p.add(crate::tone::disc(c, 29.0 * u, |q| mix(top, t.c2, down(q, 29.0 * u))));
    p.circle_stroke(c, 28.5 * u, Stroke::new(1.0, Color32::from_white_alpha(16)));
    let d = dir(135.0 + 270.0 * frac);
    p.line_segment([c + d * 12.0 * u, c + d * 24.0 * u], Stroke::new(2.8 * u, color));
}
