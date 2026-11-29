//! The hardware-drawn parts of the plugins (docs/design/BASELINE.md › Styling › Plugin look):
//! knobs, amp faces, chain blocks and jacks, with every colour made from the theme tokens.
//! `on()` is true while a plugin draws itself (`Guard`); only the Tone workbench reads it, to
//! pick those drawings. Buttons, windows and type are the app's own (`fl`) everywhere.

use crate::theme::{Theme, mix};
use eframe::egui::{
    self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
    epaint::{Mesh, Shadow},
};
use std::cell::Cell;

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
}

/// True while the right-hand column is being drawn.
pub fn on() -> bool {
    ON.with(|c| c.get())
}

/// Turns the hardware look on until dropped.
pub struct Guard(bool);

impl Guard {
    pub fn new() -> Guard {
        Guard(ON.with(|c| c.replace(true)))
    }
}

impl Default for Guard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        ON.with(|c| c.set(self.0));
    }
}

pub const GLASS_R: u8 = 4;
pub const BUTTON_R: u8 = 5;
/// Height of the solid ledge under a button that is not pressed.
pub const LEDGE: f32 = 1.0;

const BLACK: Color32 = Color32::BLACK;
const WHITE: Color32 = Color32::WHITE;

/// The hardware greys: `bg` lightened (k > 0, towards white) or darkened (k < 0, towards
/// black). With Kanagawa's `bg` these are exactly the A2 board's colours.
pub fn tone(t: &Theme, k: f32) -> Color32 {
    if k >= 0.0 { mix(t.bg, WHITE, k) } else { mix(t.bg, BLACK, -k) }
}

/// Button borders and the darkest lines.
pub fn edge(t: &Theme) -> Color32 {
    tone(t, -0.68)
}
/// The solid ledge under a raised button.
pub fn ledge(t: &Theme) -> Color32 {
    tone(t, -0.45)
}
/// Engraved label ink.
pub fn engraved(t: &Theme) -> Color32 {
    mix(t.text, t.bg, 0.10)
}
/// Text on a button face.
pub fn button_ink(t: &Theme) -> Color32 {
    mix(t.text, t.bright, 0.55)
}
/// The colour LEDs and lit displays glow in.
pub fn led_color(t: &Theme) -> Color32 {
    t.ok
}

fn white(a: f32) -> Color32 {
    Color32::from_white_alpha((a * 255.0) as u8)
}
fn black(a: f32) -> Color32 {
    Color32::from_black_alpha((a * 255.0) as u8)
}

/// Points around a rounded rectangle, clockwise from the top right corner.
fn rounded(r: Rect, rad: f32) -> Vec<Pos2> {
    let rad = rad.min(r.width() / 2.0).min(r.height() / 2.0).max(0.0);
    let corners = [
        (r.right() - rad, r.top() + rad, -90.0f32),
        (r.right() - rad, r.bottom() - rad, 0.0),
        (r.left() + rad, r.bottom() - rad, 90.0),
        (r.left() + rad, r.top() + rad, 180.0),
    ];
    let mut pts = Vec::with_capacity(4 * 9);
    for (cx, cy, a0) in corners {
        for i in 0..=8 {
            let a = (a0 + 90.0 * i as f32 / 8.0).to_radians();
            pts.push(Pos2::new(cx + rad * a.cos(), cy + rad * a.sin()));
        }
    }
    pts
}

/// A rounded rectangle filled with a vertical gradient: `col(f)` gives the colour at fraction
/// `f` (0 top, 1 bottom). The anti-aliased edge comes from a plain fill underneath.
pub fn gradient(r: Rect, rad: f32, col: impl Fn(f32) -> Color32) -> Vec<Shape> {
    let mut out = vec![Shape::rect_filled(r, CornerRadius::same(rad as u8), col(1.0))];
    let inner = r.shrink(0.6);
    if inner.height() < 1.0 || inner.width() < 1.0 {
        return out;
    }
    // Horizontal bands so a three-stop gradient keeps its middle stop.
    let mut pts = rounded(inner, (rad - 0.6).max(0.0));
    let f = |y: f32| ((y - inner.top()) / inner.height()).clamp(0.0, 1.0);
    let mut m = Mesh::default();
    // Fan from the centre, with extra rings so the middle of the gradient is sampled.
    let c = inner.center();
    m.colored_vertex(c, col(f(c.y)));
    pts.dedup_by(|a, b| (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01);
    let n = pts.len() as u32;
    for ring in [0.5f32, 1.0] {
        for q in &pts {
            let v = Pos2::new(c.x + (q.x - c.x) * ring, c.y + (q.y - c.y) * ring);
            m.colored_vertex(v, col(f(v.y)));
        }
    }
    for i in 0..n {
        let j = (i + 1) % n;
        m.add_triangle(0, 1 + i, 1 + j);
        m.add_triangle(1 + i, 1 + n + i, 1 + n + j);
        m.add_triangle(1 + i, 1 + n + j, 1 + j);
    }
    out.push(Shape::mesh(m));
    out
}

/// A shadow cast inward from the top edge (CSS `inset 0 Ypx Bpx`), drawn as fading lines.
pub fn inset_top(r: Rect, rad: f32, depth: f32, alpha: f32) -> Vec<Shape> {
    let n = depth.ceil() as i32;
    (0..n)
        .map(|i| {
            let k = 1.0 - i as f32 / depth;
            let y = r.top() + 1.5 + i as f32;
            let inset = if (y - r.top()) < rad { rad - ((rad * rad) - (rad - (y - r.top())).powi(2)).max(0.0).sqrt() } else { 0.0 };
            Shape::line_segment(
                [Pos2::new(r.left() + inset + 1.0, y), Pos2::new(r.right() - inset - 1.0, y)],
                Stroke::new(1.0, black(alpha * k * k)),
            )
        })
        .collect()
}

/// A glass well's face (drawn before its contents): near-black, lighter at the top centre.
pub fn glass_face(t: &Theme, r: Rect) -> Vec<Shape> {
    let (top, bottom) = (tone(t, -0.29), tone(t, -0.73));
    gradient(r, GLASS_R as f32, |f| mix(top, bottom, (f / 0.75).min(1.0)))
}

/// A glass well's rim (drawn after its contents): the deep inner shadow along the top, the
/// black edge and the highlight under the bottom edge.
pub fn glass_rim(_t: &Theme, r: Rect) -> Vec<Shape> {
    let rad = GLASS_R as f32;
    let mut out = inset_top(r, rad, 6.0, 0.95);
    out.push(Shape::rect_stroke(r, CornerRadius::same(GLASS_R), Stroke::new(1.0, BLACK), StrokeKind::Inside));
    out.push(Shape::line_segment(
        [Pos2::new(r.left() + rad, r.bottom() + 0.5), Pos2::new(r.right() - rad, r.bottom() + 0.5)],
        Stroke::new(1.0, white(0.09)),
    ));
    out
}

/// A hardware button inside `r` (the ledge included). Returns the face rect, where the label
/// goes. `face` tints the face (a lit M/S button); `None` is the plain grey button.
pub fn button(p: &Painter, t: &Theme, r: Rect, pressed: bool, hovered: bool, face: Option<Color32>) -> Rect {
    let up = Rect::from_min_max(r.min, Pos2::new(r.right(), r.bottom() - LEDGE));
    let f = if pressed { up.translate(Vec2::new(0.0, 0.5)) } else { up };
    let rad = BUTTON_R as f32;
    let cr = CornerRadius::same(BUTTON_R);
    let lift = if hovered { 0.02 } else { 0.0 };
    if !pressed {
        p.add(Shadow { offset: [0, 2], blur: 3, spread: 0, color: black(0.15) }.as_shape(up, cr));
        p.rect_filled(up.translate(Vec2::new(0.0, LEDGE)), cr, ledge(t));
    } else {
        p.line_segment([Pos2::new(f.left() + rad, f.bottom() + 0.5), Pos2::new(f.right() - rad, f.bottom() + 0.5)], Stroke::new(1.0, white(0.08)));
    }
    match (face, pressed) {
        (Some(c), _) => {
            let (a, b) = (mix(c, WHITE, 0.15 + lift), mix(c, BLACK, 0.2));
            p.extend(gradient(f, rad, |k| mix(a, b, k)));
        }
        (None, false) => {
            let (a, m, b) = (tone(t, 0.105 + lift), tone(t, 0.085 + lift), tone(t, 0.072 + lift));
            p.extend(gradient(f, rad, |k| if k < 0.5 { mix(a, m, k * 2.0) } else { mix(m, b, (k - 0.5) * 2.0) }));
        }
        (None, true) => {
            let (a, b) = (tone(t, 0.07 + lift), tone(t, 0.085 + lift));
            p.extend(gradient(f, rad, |k| mix(a, b, k)));
        }
    }
    if pressed {
        p.extend(inset_top(f, rad, 2.0, 0.18));
    } else {
        p.line_segment(
            [Pos2::new(f.left() + rad * 0.6, f.top() + 1.5), Pos2::new(f.right() - rad * 0.6, f.top() + 1.5)],
            Stroke::new(1.0, white(if face.is_some() { 0.12 } else { 0.045 })),
        );
    }
    p.rect_stroke(f, cr, Stroke::new(1.0, tone(t, -0.3)), StrokeKind::Inside);
    f
}

/// An LED (8 px across at r = 4): lit with a highlight and a glow, or dark.
pub fn led(p: &Painter, c: Pos2, r: f32, color: Color32, on: bool) {
    if on {
        for (k, a) in [(2.6, 0.08), (1.9, 0.16), (1.35, 0.30)] {
            p.circle_filled(c, r * k, color.gamma_multiply(a));
        }
        p.circle_filled(c, r, mix(color, BLACK, 0.35));
        p.circle_filled(c + Vec2::new(-r * 0.12, -r * 0.16), r * 0.78, color);
        p.circle_filled(c + Vec2::new(-r * 0.3, -r * 0.4), r * 0.36, Color32::from_rgb(0xff, 0xf6, 0xdc).gamma_multiply(0.9));
    } else {
        let (hi, lo) = (mix(t_text_off(color), BLACK, 0.6), mix(t_text_off(color), BLACK, 0.81));
        p.circle_filled(c, r, lo);
        p.circle_filled(c + Vec2::new(-r * 0.3, -r * 0.35), r * 0.45, hi.gamma_multiply(0.8));
        p.circle_stroke(c, r, Stroke::new(1.0, black(0.8)));
    }
}

/// An unlit LED is a warm dark grey whatever its colour (the A2 board's #5a5648 → #2a2822).
fn t_text_off(_c: Color32) -> Color32 {
    Color32::from_rgb(0xdc, 0xd7, 0xba)
}

/// Engraved upper-case label text, painted at `pos` (left, vertically centred): dark edge
/// above, faint highlight below. 12 px with 0.2 em spacing for titles, 10 px / 0.14 em small.
pub fn engrave(p: &Painter, t: &Theme, pos: Pos2, text: &str, size: f32) -> Rect {
    let g = engrave_galley(p, t, text, size);
    let at = Pos2::new(pos.x, pos.y - g.size().y / 2.0);
    p.galley_with_override_text_color(at + Vec2::new(0.0, -1.0), g.clone(), black(0.9));
    p.galley_with_override_text_color(at + Vec2::new(0.0, 1.0), g.clone(), white(0.08));
    p.galley(at, g.clone(), engraved(t));
    Rect::from_min_size(at, g.size())
}

pub fn engrave_galley(p: &Painter, t: &Theme, text: &str, size: f32) -> std::sync::Arc<egui::Galley> {
    let spacing = if size >= 12.0 { 0.2 } else { 0.14 };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &text.to_uppercase(),
        0.0,
        egui::TextFormat { font_id: crate::fonts::heading(size), color: engraved(t), extra_letter_spacing: size * spacing, ..Default::default() },
    );
    p.layout_job(job)
}
