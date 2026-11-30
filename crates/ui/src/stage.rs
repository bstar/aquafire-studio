//! The Kit view's stage as a studio floor seen from above (BASELINE › Kit view › Stage, design
//! board "Kit · A Studio floor"): concrete with tape marks where the room mics stand, a rug under
//! the kit, coated drumheads in chrome hoops, lathed bronze cymbals, SM57s on booms, pencil
//! overheads and big room condensers on stands. Fixed, physical colours: it looks the same in
//! every theme. Only drawing lives here; the Kit view does the clicks and drags.

use crate::tone::disc;
use aquafire_studio_model::MicBody;
use eframe::egui::{self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, TextureHandle, Vec2, epaint::Mesh, epaint::Vertex};
use std::f32::consts::TAU;

/// The stage's textures, made once.
pub struct Art {
    grain: TextureHandle,
    concrete: TextureHandle,
    weave: TextureHandle,
}

fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263) ^ seed.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

/// Smooth noise that tiles every `period` cells.
fn value(x: f32, y: f32, period: i32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let g = |i: i32, j: i32| hash(i.rem_euclid(period), j.rem_euclid(period), seed);
    let a = g(x0, y0) + (g(x0 + 1, y0) - g(x0, y0)) * s(fx);
    let b = g(x0, y0 + 1) + (g(x0 + 1, y0 + 1) - g(x0, y0 + 1)) * s(fx);
    a + (b - a) * s(fy)
}

/// Layered noise over a `size`-pixel tile, 0…1.
fn fbm(px: usize, py: usize, size: usize, base: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm) = (0.0, 1.0, 0.0);
    for o in 0..octaves {
        let period = base << o;
        let k = period as f32 / size as f32;
        sum += value(px as f32 * k, py as f32 * k, period, seed + o) * amp;
        norm += amp;
        amp *= 0.5;
    }
    sum / norm
}

fn image(size: usize, f: impl Fn(usize, usize) -> Color32) -> egui::ColorImage {
    let px = (0..size * size).map(|i| f(i % size, i / size)).collect();
    egui::ColorImage::new([size, size], px)
}

impl Art {
    pub fn new(ctx: &egui::Context) -> Art {
        let o = egui::TextureOptions::LINEAR_REPEAT;
        // Dark speckle for coated heads and the rug.
        let grain = image(128, |x, y| {
            let n = hash(x as i32, y as i32, 7) * 0.6 + fbm(x, y, 128, 16, 3, 11) * 0.4;
            Color32::from_black_alpha(((n - 0.35).max(0.0) * 150.0) as u8)
        });
        let concrete = image(256, |x, y| {
            let n = fbm(x, y, 256, 4, 5, 3);
            let speck = hash(x as i32, y as i32, 5);
            let v = 34.0 + n * 30.0 + if speck > 0.985 { 18.0 } else if speck < 0.01 { -10.0 } else { 0.0 };
            Color32::from_rgb(v as u8, v as u8, (v + 4.0) as u8)
        });
        // A woven rug: warp and weft over each other, deep red with wear.
        let weave = image(64, |x, y| {
            let over = ((x / 3) + (y / 3)) % 2 == 0;
            let along = if over { (y % 3) as f32 } else { (x % 3) as f32 };
            let shade = 1.0 - (along - 1.0).abs() * 0.18;
            let wear = fbm(x, y, 64, 4, 3, 21);
            let k = shade * (0.78 + wear * 0.4);
            Color32::from_rgb((104.0 * k) as u8, (40.0 * k) as u8, (38.0 * k) as u8)
        });
        Art {
            grain: ctx.load_texture("kit-grain", grain, o),
            concrete: ctx.load_texture("kit-concrete", concrete, o),
            weave: ctx.load_texture("kit-weave", weave, o),
        }
    }
}

pub fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn mix(a: Color32, b: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k).round() as u8;
    Color32::from_rgba_unmultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()))
}

/// A colour along gradient stops `(at, colour)`.
fn ramp(stops: &[(f32, Color32)], t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        if t <= w[1].0 {
            return mix(w[0].1, w[1].1, (t - w[0].0) / (w[1].0 - w[0].0).max(1e-4));
        }
    }
    stops.last().map_or(Color32::WHITE, |s| s.1)
}

/// Polished chrome lit from the top left, by angle around a ring.
fn chrome(a: f32) -> Color32 {
    let v = 0.55 + 0.33 * (a + 2.36).cos() + 0.12 * (3.0 * a).cos();
    ramp(&[(0.0, rgb(0x5e6068)), (0.5, rgb(0xb4b7c0)), (0.8, rgb(0xeef0f5)), (1.0, rgb(0xffffff))], v)
}

/// A ring from `r0` to `r1`, coloured by angle.
fn ring(p: &Painter, c: Pos2, r0: f32, r1: f32, col: impl Fn(f32) -> Color32) {
    let mut m = Mesh::default();
    const SEG: u32 = 72;
    for k in 0..SEG {
        let a = k as f32 / SEG as f32 * TAU;
        let d = Vec2::new(a.cos(), a.sin());
        let cl = col(a);
        m.colored_vertex(c + d * r0, cl);
        m.colored_vertex(c + d * r1, cl);
    }
    for k in 0..SEG {
        let (i, j) = (2 * k, 2 * ((k + 1) % SEG));
        m.add_triangle(i, i + 1, j + 1);
        m.add_triangle(i, j + 1, j);
    }
    p.add(Shape::mesh(m));
}

/// A texture laid over a circle (tiles every `tile` points).
fn textured_disc(p: &Painter, tex: &TextureHandle, c: Pos2, r: f32, tile: f32, tint: Color32) {
    let mut m = Mesh::with_texture(tex.id());
    const SEG: u32 = 48;
    let uv = |q: Pos2| Pos2::new(q.x / tile, q.y / tile);
    m.vertices.push(Vertex { pos: c, uv: uv(c), color: tint });
    for k in 0..SEG {
        let a = k as f32 / SEG as f32 * TAU;
        let q = c + Vec2::new(a.cos(), a.sin()) * r;
        m.vertices.push(Vertex { pos: q, uv: uv(q), color: tint });
    }
    for k in 0..SEG {
        m.add_triangle(0, 1 + k, 1 + (k + 1) % SEG);
    }
    p.add(Shape::mesh(m));
}

fn textured_rect(p: &Painter, tex: &TextureHandle, r: Rect, tile: f32, tint: Color32) {
    let uv = Rect::from_min_max(Pos2::new(r.left() / tile, r.top() / tile), Pos2::new(r.right() / tile, r.bottom() / tile));
    p.image(tex.id(), r, uv, tint);
}

/// A soft shadow under a round thing, the light up and to the left.
fn shadow(p: &Painter, c: Pos2, r: f32) {
    for k in 0..5 {
        p.circle_filled(c + Vec2::new(4.0, 7.0), r + 6.0 - k as f32 * 2.0, Color32::from_black_alpha(22));
    }
}

fn shadow_rect(p: &Painter, r: Rect, round: u8) {
    for k in 0..5 {
        p.rect_filled(r.translate(Vec2::new(4.0, 7.0)).expand(6.0 - k as f32 * 2.0), CornerRadius::same(round + 4), Color32::from_black_alpha(22));
    }
}

/// The picked drum's warm glow.
fn glow(p: &Painter, c: Pos2, r: f32, col: Color32) {
    for k in 0..7 {
        p.circle_filled(c, r + 16.0 - k as f32 * 2.2, col.gamma_multiply(0.07));
    }
}

/// The floor: concrete, the room's tape marks, the rug the kit stands on.
pub fn floor(p: &Painter, art: &Art, rect: Rect, rug: Rect, marks: &[(f32, String)]) {
    textured_rect(p, &art.concrete, rect, 256.0, Color32::WHITE);
    // A little light from the top left.
    p.rect_filled(rect, CornerRadius::same(4), Color32::from_white_alpha(4));
    let tape = rgb(0xd9cfae);
    for (y, text) in marks {
        let mut x = rect.left() + 16.0;
        while x < rect.right() - 64.0 {
            p.line_segment([Pos2::new(x, *y), Pos2::new(x + 3.0, *y)], Stroke::new(1.5, rgb(0xe6c384).gamma_multiply(0.45)));
            x += 9.0;
        }
        let r = Rect::from_center_size(Pos2::new(rect.right() - 36.0, *y), Vec2::new(42.0, 16.0));
        p.rect_filled(r, CornerRadius::same(2), tape.gamma_multiply(0.9));
        p.text(r.center(), egui::Align2::CENTER_CENTER, text, crate::fonts::mono_medium(10.0), rgb(0x3a3326));
    }
    shadow_rect(p, rug, 6);
    textured_rect(p, &art.weave, rug, 64.0, Color32::WHITE);
    // The border band and its gold line.
    p.rect_stroke(rug, CornerRadius::same(6), Stroke::new(10.0, rgb(0x2c3a5a)), egui::StrokeKind::Inside);
    p.rect_stroke(rug.shrink(12.0), CornerRadius::same(3), Stroke::new(1.5, rgb(0xc9a45a).gamma_multiply(0.7)), egui::StrokeKind::Inside);
    textured_rect(p, &art.grain, rug, 128.0, Color32::from_white_alpha(140));
}

/// The drummer's stool.
pub fn throne(p: &Painter, c: Pos2, r: f32) {
    shadow(p, c, r);
    p.add(disc(c, r, |q| ramp(&[(0.0, rgb(0x4a4038)), (1.0, rgb(0x16120f))], q.distance(c - Vec2::new(r * 0.2, r * 0.25)) / (r * 1.3))));
    p.circle_stroke(c, r * 0.72, Stroke::new(1.0, rgb(0x6a5a4c).gamma_multiply(0.6)));
}

/// A drum from above: shell, chrome hoop and lugs, a coated head. `lit` 1 just hit … 0.
#[allow(clippy::too_many_arguments)]
pub fn drum(p: &Painter, art: &Art, c: Pos2, r: f32, shell: Color32, picked: Option<Color32>, lit: f32, over: bool) {
    if let Some(g) = picked {
        glow(p, c, r, g);
    }
    shadow(p, c, r + 4.0);
    p.circle_filled(c, r + 4.0, shell);
    p.circle_stroke(c, r + 4.0, Stroke::new(1.0, Color32::from_black_alpha(90)));
    ring(p, c, r - 1.5, r + 2.5, chrome);
    let n = if r > 30.0 { 8 } else { 6 };
    for k in 0..n {
        let a = k as f32 / n as f32 * TAU + 0.2;
        let q = c + Vec2::new(a.cos(), a.sin()) * (r + 5.0);
        let lug = Rect::from_center_size(q, Vec2::splat(6.0));
        p.rect_filled(lug, CornerRadius::same(2), chrome(a + 0.6));
        p.rect_stroke(lug, CornerRadius::same(2), Stroke::new(0.5, Color32::from_black_alpha(140)), egui::StrokeKind::Inside);
    }
    let hl = c - Vec2::new(r * 0.12, r * 0.22);
    let head = [(0.0, rgb(0xf4efe2)), (0.7, rgb(0xddd6c4)), (1.0, rgb(0xb9b19c))];
    p.add(disc(c, r - 1.5, |q| mix(ramp(&head, q.distance(hl) / (r * 1.25)), Color32::WHITE, lit * 0.5)));
    textured_disc(p, &art.grain, c, r - 1.5, 128.0, Color32::from_white_alpha(130));
    p.circle_filled(c, r * 0.3, Color32::from_black_alpha(10));
    if lit > 0.0 {
        // Where the stick just landed.
        p.circle_filled(c + Vec2::new(-r * 0.15, r * 0.2), r * 0.17, rgb(0x7b6a50).gamma_multiply(0.35 * lit));
    }
    if over {
        p.circle_stroke(c, r - 1.5, Stroke::new(1.5, Color32::from_white_alpha(70)));
    }
}

/// The bass drum lying on its side: lacquered shell, both hoops, the pedal at the drummer's end.
pub fn kick(p: &Painter, c: Pos2, r: f32, picked: Option<Color32>, lit: f32, over: bool) {
    let (w, h) = (r * 2.1, r * 1.5);
    let body = Rect::from_center_size(c, Vec2::new(w, h));
    if let Some(g) = picked {
        for k in 0..7 {
            p.rect_filled(body.expand(16.0 - k as f32 * 2.2), CornerRadius::same(18), g.gamma_multiply(0.07));
        }
    }
    shadow_rect(p, body, 10);
    let lacquer = mix(rgb(0x7a2f22), rgb(0xc0503a), lit * 0.6 + if over { 0.08 } else { 0.0 });
    p.rect_filled(body, CornerRadius::same(10), lacquer);
    // Light along the shell's curve.
    for (f, a) in [(0.2, 26u8), (0.32, 14), (0.68, 8)] {
        p.rect_filled(Rect::from_min_size(Pos2::new(body.left() + 3.0, body.top() + f * h - 1.5), Vec2::new(w - 6.0, 3.0)), CornerRadius::ZERO, Color32::from_white_alpha(a));
    }
    p.rect_stroke(body, CornerRadius::same(10), Stroke::new(1.0, Color32::from_black_alpha(110)), egui::StrokeKind::Inside);
    for y in [body.top(), body.bottom()] {
        let hoop = Rect::from_center_size(Pos2::new(c.x, y), Vec2::new(w + 8.0, 12.0));
        p.rect_filled(hoop, CornerRadius::same(5), rgb(0x2b2b2f));
        p.rect_stroke(hoop, CornerRadius::same(5), Stroke::new(2.5, rgb(0xc8cad2)), egui::StrokeKind::Inside);
        p.line_segment([hoop.left_top() + Vec2::new(6.0, 3.0), hoop.right_top() + Vec2::new(-6.0, 3.0)], Stroke::new(1.0, Color32::from_white_alpha(120)));
    }
    let pedal = Rect::from_min_size(Pos2::new(c.x - 9.0, body.bottom() + 8.0), Vec2::new(18.0, 34.0));
    shadow_rect(p, pedal, 3);
    p.rect_filled(pedal, CornerRadius::same(4), rgb(0xb4b7c0));
    p.rect_filled(pedal.shrink(3.0), CornerRadius::same(3), rgb(0x3a3a40));
}

/// A cymbal from above: lathed bronze, its bell, a light streak; a china's turned-up edge.
pub fn cymbal(p: &Painter, c: Pos2, r: f32, china: bool, picked: Option<Color32>, lit: f32, over: bool) {
    if let Some(g) = picked {
        glow(p, c, r, g);
    }
    shadow(p, c, r);
    let hl = c - Vec2::new(r * 0.08, r * 0.12);
    let bronze = if china {
        vec![(0.0, rgb(0xd9b77a)), (0.5, rgb(0x9a7337)), (1.0, rgb(0x5e4219))]
    } else {
        vec![(0.0, rgb(0xf7d58e)), (0.12, rgb(0xc99a45)), (0.16, rgb(0xe3b766)), (0.6, rgb(0xb8863a)), (1.0, rgb(0x8a6024))]
    };
    p.add(disc(c, r, |q| mix(ramp(&bronze, q.distance(hl) / (r * 1.15)), rgb(0xfff0c8), lit * 0.45)));
    // Lathe grooves.
    let mut k = r * 0.26;
    let mut odd = false;
    while k < r - 1.0 {
        p.circle_stroke(c, k, Stroke::new(0.8, if odd { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(26) }));
        k += 2.2;
        odd = !odd;
    }
    p.add(disc(c, r * 0.24, |q| ramp(&[(0.0, rgb(0xf3d48e)), (1.0, rgb(0xc99a45))], q.distance(hl) / (r * 0.3))));
    p.circle_stroke(c, r * 0.24, Stroke::new(1.0, rgb(0x7a5420).gamma_multiply(0.6)));
    p.circle_filled(c, r * 0.07, rgb(0x2a2a2a));
    if china {
        p.circle_stroke(c, r - 2.5, Stroke::new(3.0, rgb(0x3b2a10).gamma_multiply(0.55)));
    }
    // The light catching it.
    for (a0, a1, alpha) in [(-2.8f32, -1.9f32, 60u8), (0.3, 0.9, 24)] {
        let pts: Vec<Pos2> = (0..=12).map(|i| a0 + (a1 - a0) * i as f32 / 12.0).map(|a| c + Vec2::new(a.cos(), a.sin()) * r * 0.62).collect();
        p.add(Shape::line(pts, Stroke::new(r * 0.13, Color32::from_white_alpha(alpha))));
    }
    if over {
        p.circle_stroke(c, r, Stroke::new(1.5, Color32::from_white_alpha(80)));
    }
}

/// A label on a dark pill with a coloured edge.
pub fn tag(p: &Painter, at: Pos2, text: &str, edge: Color32, bright: bool) -> Rect {
    let g = p.layout_no_wrap(text.to_string(), crate::fonts::mono_medium(10.0), if bright { Color32::WHITE } else { rgb(0xe9e4d0) });
    let r = Rect::from_center_size(at, g.size() + Vec2::new(10.0, 5.0));
    p.rect_filled(r, CornerRadius::same(3), rgb(0x121216).gamma_multiply(0.86));
    p.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0, edge.gamma_multiply(if bright { 1.0 } else { 0.7 })), egui::StrokeKind::Inside);
    p.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
    r
}

/// A mic grille seen end-on.
fn grille(p: &Painter, c: Pos2, r: f32, silent: bool) {
    let hl = c - Vec2::new(r * 0.25, r * 0.3);
    let (a, b) = if silent { (rgb(0x55565c), rgb(0x2a2b30)) } else { (rgb(0xd6d8de), rgb(0x5b5e66)) };
    p.add(disc(c, r, |q| ramp(&[(0.0, a), (1.0, b)], q.distance(hl) / (r * 1.4))));
    let step = 2.6;
    let n = (r / step) as i32;
    for i in -n..=n {
        for j in -n..=n {
            let q = c + Vec2::new(i as f32, j as f32) * step;
            if q.distance(c) < r - 1.0 {
                p.circle_filled(q, 0.6, Color32::from_black_alpha(110));
            }
        }
    }
}

/// How a mic is held.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mount {
    /// On a boom coming in from outside the kit.
    Boom,
    /// On a boom from the drummer's end, over the kit.
    Overhead,
    /// On a tripod stand on the floor.
    Stand,
}

fn line(p: &Painter, a: Pos2, b: Pos2, w: f32, col: Color32) {
    p.line_segment([a, b], Stroke::new(w, col));
}

/// A cylinder along `a`→`b`, `w` wide, lit from the top left.
fn tube(p: &Painter, a: Pos2, b: Pos2, w: f32, col: Color32) {
    let d = (b - a).normalized();
    let side = Vec2::new(-d.y, d.x);
    let off = Vec2::new(4.0, 6.0);
    line(p, a + off * 0.6, b + off * 0.6, w, Color32::from_black_alpha(70));
    line(p, a, b, w, col);
    // The lit edge faces up and left.
    let lit = if side.dot(Vec2::new(-0.6, -0.8)) > 0.0 { side } else { -side };
    line(p, a + lit * w * 0.25, b + lit * w * 0.25, (w * 0.22).max(1.0), mix(col, Color32::WHITE, 0.35));
}

/// A mic seen from above: its head at `c` aimed along `aim` (unit), body and mount behind.
pub fn mic(p: &Painter, c: Pos2, aim: Vec2, body: MicBody, mount: Mount, silent: bool, ring_col: Option<Color32>) {
    let back = -aim;
    let side = Vec2::new(-back.y, back.x);
    let len = match body {
        MicBody::Dynamic => 20.0,
        MicBody::BigDynamic => 24.0,
        MicBody::Kick => 16.0,
        MicBody::Large => 22.0,
        MicBody::Pencil => 32.0,
        MicBody::Ribbon => 22.0,
    };
    let tail = c + back * len;
    // The mount.
    match mount {
        Mount::Boom | Mount::Overhead => {
            let end = c + back * (len + 46.0);
            let off = Vec2::new(5.0, 8.0);
            line(p, tail + off, end + off, 5.0, Color32::from_black_alpha(80));
            line(p, tail, end, 3.0, rgb(0xb4b7c0));
            line(p, tail, end, 1.0, Color32::from_white_alpha(140));
            p.circle_filled(end, 3.5, rgb(0x2a2a30));
        }
        Mount::Stand => {
            let base = c + Vec2::new(0.0, 34.0);
            p.add(Shape::ellipse_filled(base + Vec2::new(8.0, 4.0), Vec2::new(24.0, 6.0), Color32::from_black_alpha(90)));
            for k in 0..3 {
                let a = 0.5 + k as f32 * TAU / 3.0;
                line(p, base, base + Vec2::new(a.cos(), a.sin()) * 18.0, 3.0, rgb(0x3a3a42));
            }
            line(p, base, c, 3.0, rgb(0xb4b7c0));
            // The cable away across the floor.
            let pts: Vec<Pos2> = (0..=10).map(|i| i as f32 / 10.0).map(|f| base + Vec2::new(f * 40.0, (f * 3.0).sin() * 6.0 + f * 10.0)).collect();
            p.add(Shape::line(pts, Stroke::new(1.5, rgb(0x15151a))));
        }
    }
    let dark = if silent { rgb(0x2a2b30) } else { rgb(0x2a2a30) };
    match body {
        MicBody::Dynamic => {
            tube(p, c, tail, 11.0, dark);
            grille(p, c, 7.0, silent);
        }
        MicBody::BigDynamic => {
            tube(p, c + back * 4.0, tail, 14.0, rgb(0x34343c));
            // The slotted front of an MD 421 / the clip-on's head.
            line(p, c - side * 8.0, c + side * 8.0, 9.0, rgb(0x1c1c20));
            for k in -3..=3 {
                let q = c + side * (k as f32 * 2.2);
                line(p, q - aim * 3.5, q + aim * 3.5, 0.8, if silent { rgb(0x44454a) } else { rgb(0x8a8c94) });
            }
        }
        MicBody::Kick => {
            tube(p, c + back * 6.0, tail, 16.0, dark);
            grille(p, c, 11.0, silent);
            ring(p, c, 11.0, 12.5, chrome);
        }
        MicBody::Large => {
            tube(p, c, tail, 18.0, if silent { rgb(0x3a3b40) } else { rgb(0x9c9ea6) });
            grille(p, c, 12.0, silent);
            ring(p, c, 12.0, 15.0, chrome);
            line(p, c - side * 12.0, c + side * 12.0, 1.5, rgb(0x77787e));
        }
        MicBody::Pencil => {
            tube(p, c, tail, 10.0, rgb(0x2e2e36));
            let cap = c + back * 9.0;
            tube(p, c, cap, 10.0, if silent { rgb(0x3a3b40) } else { rgb(0xb8bbc3) });
            for k in 1..4 {
                let q = c + back * (k as f32 * 2.3);
                line(p, q - side * 4.5, q + side * 4.5, 0.8, Color32::from_black_alpha(120));
            }
        }
        MicBody::Ribbon => {
            tube(p, c + back * 6.0, tail, 10.0, dark);
            // The long grille, across the aim.
            let a = c - side * 11.0;
            let b = c + side * 11.0;
            line(p, a + Vec2::new(4.0, 6.0) * 0.6, b + Vec2::new(4.0, 6.0) * 0.6, 13.0, Color32::from_black_alpha(70));
            line(p, a, b, 13.0, if silent { rgb(0x44454a) } else { rgb(0x9a9ca4) });
            p.circle_filled(a, 6.5, if silent { rgb(0x44454a) } else { rgb(0x9a9ca4) });
            p.circle_filled(b, 6.5, if silent { rgb(0x44454a) } else { rgb(0x9a9ca4) });
            for k in -5..=5 {
                let q = c + side * (k as f32 * 2.0);
                line(p, q - aim * 5.0, q + aim * 5.0, 0.8, Color32::from_black_alpha(110));
            }
        }
    }
    if let Some(col) = ring_col {
        p.circle_stroke(c, 17.0, Stroke::new(2.0, col));
    }
}

/// A red slash across a muted mic.
pub fn muted(p: &Painter, c: Pos2, col: Color32) {
    p.line_segment([c + Vec2::new(-8.0, 8.0), c + Vec2::new(8.0, -8.0)], Stroke::new(2.5, col));
}
