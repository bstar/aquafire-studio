//! The app's own look (docs/design/BASELINE.md › Styling): raised bevelled buttons that are
//! held in while on, recessed wells, dark readouts (with a flat CRT background where the spec
//! says so), LEDs and windows with a title strip. Plugins use it too; `hw` only draws their
//! hardware parts (knobs, amp faces, chain blocks, jacks).

use crate::fonts;
use crate::hw::{gradient, inset_top};
use crate::theme::{Theme, mix};
use eframe::egui::{
    self, Color32, CornerRadius, Galley, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
    epaint::Mesh,
};
use std::sync::Arc;

/// Buttons, readouts and windows.
pub const R: f32 = 4.0;
pub const WELL_R: f32 = 6.0;

const BLACK: Color32 = Color32::BLACK;
const WHITE: Color32 = Color32::WHITE;

fn white(a: f32) -> Color32 {
    Color32::from_white_alpha((a * 255.0) as u8)
}
fn black(a: f32) -> Color32 {
    Color32::from_black_alpha((a * 255.0) as u8)
}
fn cr(r: f32) -> CornerRadius {
    CornerRadius::same(r as u8)
}

/// How a button's face is drawn.
#[derive(Clone, Copy, PartialEq)]
pub enum Face {
    /// Raised.
    Up,
    /// Held in: on, selected.
    On,
    /// A lit step button.
    Lit,
    /// A step that is off: a little darker than a plain button.
    Step,
    /// Filled with a colour (M / S / R while on).
    Tint(Color32),
    /// Can't be used now.
    Off,
}

/// The label colour for a face.
pub fn ink(t: &Theme, face: Face) -> Color32 {
    match face {
        Face::Up => t.text,
        Face::On => t.accent,
        Face::Lit | Face::Tint(_) => t.ink,
        Face::Step => t.dim,
        Face::Off => mix(t.dim, t.c2, 0.55),
    }
}

/// A button face filling `r`.
pub fn button(p: &Painter, t: &Theme, r: Rect, rad: f32, face: Face, hovered: bool) {
    let lift = if hovered { 0.07 } else { 0.0 };
    let (a, b) = match face {
        Face::Up => (mix(t.c1, WHITE, lift), mix(t.c2, WHITE, lift)),
        Face::On => (mix(t.c0, WHITE, lift * 0.4), mix(mix(t.c0, t.c2, 0.45), WHITE, lift * 0.4)),
        Face::Lit => (mix(t.l1, WHITE, lift), mix(t.l2, WHITE, lift)),
        Face::Step => (mix(mix(t.c2, t.c0, 0.3), WHITE, lift), mix(mix(t.c2, t.c0, 0.6), WHITE, lift)),
        Face::Tint(c) => (mix(c, WHITE, 0.12 + lift), mix(c, BLACK, 0.10)),
        Face::Off => (mix(t.c2, t.col, 0.45), mix(t.c2, t.col, 0.6)),
    };
    p.extend(gradient(r, rad, |k| mix(a, b, k)));
    match face {
        Face::On => p.extend(inset_top(r, rad, 3.0, 0.55)),
        Face::Off => {}
        _ => {
            p.line_segment([Pos2::new(r.left() + rad * 0.7, r.top() + 1.5), Pos2::new(r.right() - rad * 0.7, r.top() + 1.5)], Stroke::new(1.0, white(match face { Face::Lit => 0.5, Face::Tint(_) => 0.2, _ => 0.09 })));
        }
    }
    p.rect_stroke(r, cr(rad), Stroke::new(1.0, t.line), StrokeKind::Inside);
}

/// A recessed well for a group of buttons.
pub fn well(t: &Theme, r: Rect) -> Vec<Shape> {
    let mut out = vec![Shape::rect_filled(r, cr(WELL_R), t.well)];
    out.extend(inset_top(r.expand2(Vec2::new(0.0, 1.0)), WELL_R, 3.0, 0.5));
    out.push(Shape::line_segment([Pos2::new(r.left() + WELL_R, r.bottom() + 0.5), Pos2::new(r.right() - WELL_R, r.bottom() + 0.5)], Stroke::new(1.0, white(0.2))));
    out
}

pub fn well_at(p: &Painter, t: &Theme, r: Rect) {
    p.extend(well(t, r));
}

/// How far a row at `y` is cut in by a corner of radius `rad` on `r`.
fn corner_inset(r: Rect, rad: f32, y: f32) -> f32 {
    let d = (y - r.top()).min(r.bottom() - y);
    if d >= rad { 0.0 } else { rad - (rad * rad - (rad - d).powi(2)).max(0.0).sqrt() }
}

/// A dark readout's face. With `crt`, the flat CRT background: a green-grey face, darker left
/// and right edges and scanlines. It is all behind whatever is drawn on it afterwards.
pub fn lcd(t: &Theme, ppp: f32, r: Rect, crt: bool) -> Vec<Shape> {
    let mut out = Vec::new();
    if crt {
        let (top, bottom) = (crate::theme::rgb(0x27322f), crate::theme::rgb(0x1b2325));
        out.extend(gradient(r, R, |k| mix(top, bottom, k)));
        let inner = r.shrink(1.0);
        // The left and right 14% darken towards the edges.
        let w = inner.width() * 0.14;
        for (x_edge, x_in) in [(inner.left(), inner.left() + w), (inner.right(), inner.right() - w)] {
            let mut m = Mesh::default();
            m.colored_vertex(Pos2::new(x_edge, inner.top() + 1.0), black(0.18));
            m.colored_vertex(Pos2::new(x_in, inner.top()), Color32::TRANSPARENT);
            m.colored_vertex(Pos2::new(x_in, inner.bottom()), Color32::TRANSPARENT);
            m.colored_vertex(Pos2::new(x_edge, inner.bottom() - 1.0), black(0.18));
            m.add_triangle(0, 1, 2);
            m.add_triangle(0, 2, 3);
            out.push(Shape::mesh(m));
        }
        // Scanlines on whole device pixels: one dark line in every three.
        let pitch = (3.0 * ppp).round().max(2.0);
        let thick = ppp.round().max(1.0);
        let mut y = (inner.top() * ppp).ceil();
        while (y + thick) / ppp <= inner.bottom() {
            let (y0, y1) = (y / ppp, (y + thick) / ppp);
            let cut = corner_inset(r, R, (y0 + y1) / 2.0).max(1.0);
            out.push(Shape::rect_filled(Rect::from_min_max(Pos2::new(r.left() + cut, y0), Pos2::new(r.right() - cut, y1)), CornerRadius::ZERO, black(0.2)));
            y += pitch;
        }
    } else {
        out.push(Shape::rect_filled(r, cr(R), t.lcd));
    }
    out.extend(inset_top(r, R, 4.0, 0.6));
    out.push(Shape::rect_stroke(r, cr(R), Stroke::new(1.0, t.line), StrokeKind::Inside));
    out.push(Shape::line_segment([Pos2::new(r.left() + R, r.bottom() + 0.5), Pos2::new(r.right() - R, r.bottom() + 0.5)], Stroke::new(1.0, white(0.2))));
    out
}

pub fn lcd_at(p: &Painter, t: &Theme, r: Rect, crt: bool) {
    p.extend(lcd(t, p.ctx().pixels_per_point(), r, crt));
}

/// A field to type in or a flat inset panel: `inp` fill with an edge.
pub fn field(t: &Theme, r: Rect) -> Vec<Shape> {
    let mut out = vec![Shape::rect_filled(r, cr(R), t.inp)];
    out.extend(inset_top(r, R, 2.0, 0.35));
    out.push(Shape::rect_stroke(r, cr(R), Stroke::new(1.0, t.line), StrokeKind::Inside));
    out
}

/// A 9 px LED: lit in `color` with a highlight and a glow, or dark.
pub fn led(p: &Painter, t: &Theme, c: Pos2, color: Color32, on: bool) {
    let r = 4.5;
    if on {
        for (k, a) in [(2.3, 0.07), (1.7, 0.14), (1.3, 0.22)] {
            p.circle_filled(c, r * k, color.gamma_multiply(a));
        }
        p.circle_filled(c, r, color);
        p.circle_filled(c + Vec2::new(-r * 0.25, -r * 0.3), r * 0.42, mix(color, WHITE, 0.75));
    } else {
        p.circle_filled(c + Vec2::new(0.0, 1.0), r, white(0.2));
        p.circle_filled(c, r, t.line);
        p.circle_filled(c, r - 1.0, t.lo);
    }
}

/// A window (card): the body, and a title strip down to `strip` when it has one.
pub fn window(t: &Theme, r: Rect, strip: Option<f32>) -> Vec<Shape> {
    let mut out = vec![Shape::rect_filled(r, cr(R), t.panel)];
    if let Some(y) = strip.filter(|y| *y > r.top() + R && *y <= r.bottom()) {
        let s = Rect::from_min_max(r.min, Pos2::new(r.right(), y));
        // Rounded at the top only. A plain fill gives the anti-aliased edge; the mesh over it
        // is a fan, exact for a gradient that is linear in y.
        out.push(Shape::rect_filled(s, CornerRadius { nw: R as u8, ne: R as u8, sw: 0, se: 0 }, t.wt));
        let i = Rect::from_min_max(s.min + Vec2::splat(0.6), Pos2::new(s.right() - 0.6, y));
        let rad = R - 0.6;
        let col = |py: f32| mix(t.b2, t.wt, ((py - s.top()) / s.height()).clamp(0.0, 1.0));
        let mut pts = vec![Pos2::new(i.left(), i.bottom())];
        for (cx, a0) in [(i.left() + rad, 180.0f32), (i.right() - rad, 270.0)] {
            for k in 0..=6 {
                let a = (a0 + 90.0 * k as f32 / 6.0).to_radians();
                pts.push(Pos2::new(cx + rad * a.cos(), i.top() + rad + rad * a.sin()));
            }
        }
        pts.push(Pos2::new(i.right(), i.bottom()));
        let mut m = Mesh::default();
        let c = Pos2::new(i.center().x, i.bottom());
        m.colored_vertex(c, col(c.y));
        for q in &pts {
            m.colored_vertex(*q, col(q.y));
        }
        for k in 1..pts.len() as u32 {
            m.add_triangle(0, k, k + 1);
        }
        out.push(Shape::mesh(m));
        out.push(Shape::line_segment([Pos2::new(s.left() + R * 0.7, s.top() + 1.5), Pos2::new(s.right() - R * 0.7, s.top() + 1.5)], Stroke::new(1.0, white(0.2))));
        out.push(Shape::line_segment([Pos2::new(s.left(), y - 0.5), Pos2::new(s.right(), y - 0.5)], Stroke::new(1.0, t.line)));
    }
    out.push(Shape::rect_stroke(r, cr(R), Stroke::new(1.0, t.line), StrokeKind::Inside));
    out
}

/// Upper-case caption text with 0.08 em spacing, in the bold face.
pub fn caps(p: &Painter, text: &str, size: f32, color: Color32) -> Arc<Galley> {
    spaced(p, &text.to_uppercase(), fonts::bold(size), color, size * 0.08)
}

pub fn spaced(p: &Painter, text: &str, font: egui::FontId, color: Color32, spacing: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.append(text, 0.0, egui::TextFormat { font_id: font, color, extra_letter_spacing: spacing, ..Default::default() });
    p.layout_job(job)
}

/// A slider: a 4 px trough, the fill from `from` to `pos` (fractions of the width) and a light
/// thumb at `pos`. `r` is the trough's row: the trough is centred in it.
pub fn slider(p: &Painter, t: &Theme, r: Rect, from: f32, pos: f32, fill: Color32, thick: f32, thumb: Vec2) {
    let tr = Rect::from_center_size(r.center(), Vec2::new(r.width(), thick));
    p.rect_filled(tr.expand(1.5), cr(thick / 2.0 + 1.5), t.c2);
    p.rect_stroke(tr.expand(1.5), cr(thick / 2.0 + 1.5), Stroke::new(1.0, black(0.22)), StrokeKind::Inside);
    let (a, b) = (from.min(pos), from.max(pos));
    let f = Rect::from_min_max(Pos2::new(tr.left() + tr.width() * a, tr.top()), Pos2::new(tr.left() + tr.width() * b, tr.bottom()));
    if f.width() > 0.5 {
        p.rect_filled(f, cr(thick / 2.0), fill);
    }
    let x = (tr.left() + tr.width() * pos).clamp(tr.left() + thumb.x / 2.0, tr.right() - thumb.x / 2.0);
    let th = Rect::from_center_size(Pos2::new(x, tr.center().y), thumb);
    // A grey cap with a line across its middle.
    let th = th.expand2(Vec2::new(1.0, 0.0));
    p.rect_filled(th.translate(Vec2::new(0.0, 1.5)), cr(2.5), black(0.4));
    let (a, b) = (mix(t.dim, t.c1, 0.25), mix(t.dim, t.c1, 0.6));
    p.extend(gradient(th, 2.5, |k| mix(a, b, k)));
    p.line_segment([Pos2::new(th.center().x, th.top() + 3.0), Pos2::new(th.center().x, th.bottom() - 3.0)], Stroke::new(1.0, black(0.3)));
}

/// A meter ladder in `r`: `n` segments 1 px apart, lit up to `level` (0..1); the last `hot`
/// segments are orange.
pub fn meter(p: &Painter, t: &Theme, r: Rect, n: usize, level: f32, hot: usize) {
    let w = (r.width() - (n as f32 - 1.0)) / n as f32;
    for i in 0..n {
        let on = level * n as f32 >= i as f32 + 0.5;
        let col = if !on { t.lo } else if i + hot >= n { t.accent } else { t.ok };
        let x = r.left() + i as f32 * (w + 1.0);
        let s = Rect::from_min_max(Pos2::new(x, r.top()), Pos2::new(x + w, r.bottom()));
        let rad = (w.min(r.height()) * 0.4).min(2.0);
        if on {
            p.rect_filled(s.expand(1.0), cr(rad + 1.0), col.gamma_multiply(0.22));
        }
        p.rect_filled(s, cr(rad), col);
    }
}

/// A soft glow behind a lit glyph.
pub fn glow(p: &Painter, c: Pos2, radius: f32, color: Color32) {
    for (k, a) in [(1.0, 0.06), (0.72, 0.09), (0.48, 0.12)] {
        p.circle_filled(c, radius * k, color.gamma_multiply(a));
    }
}
