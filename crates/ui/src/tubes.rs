//! The Tube block's window: the four tubes the stage can run on, standing on a deck on the
//! same dark readout face as the amp's display. The one in the socket glows as hard as the
//! stage is driven; a click on another swaps it in.

use crate::fonts;
use crate::theme::{Theme, mix};
use eframe::egui::{self, Align2, Color32, CornerRadius, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use aquafire_studio_model::tone::{Tube, TubeKind};
use std::sync::Arc;

/// A soft light: `color` at the centre of an ellipse, fading to nothing at its edge.
fn glow(p: &egui::Painter, c: Pos2, rx: f32, ry: f32, color: Color32) {
    if color.a() == 0 {
        return;
    }
    const N: u32 = 36;
    let mut m = Mesh::default();
    m.colored_vertex(c, color);
    for i in 0..N {
        let a = std::f32::consts::TAU * i as f32 / N as f32;
        // A ring halfway out at a third of the light, so the falloff is round rather than a cone.
        m.colored_vertex(Pos2::new(c.x + rx * 0.5 * a.cos(), c.y + ry * 0.5 * a.sin()), color.gamma_multiply(0.36));
        m.colored_vertex(Pos2::new(c.x + rx * a.cos(), c.y + ry * a.sin()), Color32::TRANSPARENT);
    }
    for i in 0..N {
        let j = (i + 1) % N;
        let (a, b, c2, d) = (1 + 2 * i, 1 + 2 * j, 2 + 2 * i, 2 + 2 * j);
        m.add_triangle(0, a, b);
        m.add_triangle(a, c2, d);
        m.add_triangle(a, d, b);
    }
    p.add(Shape::mesh(m));
}

fn white(a: f32) -> Color32 {
    Color32::from_white_alpha((a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// One tube's photograph, twice: as shot (heater lit) and with the light taken out.
struct Photo {
    lit: egui::TextureHandle,
    cold: egui::TextureHandle,
    /// Width over height.
    aspect: f32,
}

#[derive(Clone)]
struct Photos(Arc<Vec<Photo>>);

/// The photographs, in `TubeKind::ALL` order. Decoded once and kept with the window.
fn photos(ctx: &egui::Context) -> Photos {
    let id = egui::Id::NULL.with("tube-photos");
    if let Some(p) = ctx.data(|d| d.get_temp::<Photos>(id)) {
        return p;
    }
    let files: [(&str, &[u8]); 4] = [
        ("12ax7", include_bytes!("../../../assets/tubes/12ax7.png")),
        ("el34", include_bytes!("../../../assets/tubes/el34.png")),
        ("kt88", include_bytes!("../../../assets/tubes/kt88.png")),
        ("300b", include_bytes!("../../../assets/tubes/300b.png")),
    ];
    let all = files
        .iter()
        .map(|(name, bytes)| {
            let (w, h, rgba) = decode(bytes).unwrap_or_else(|| (1, 1, vec![0; 4]));
            // The same picture with the heater out: nearly grey, darker, and darkest where
            // the colour was strongest (the glow itself).
            let mut out = rgba.clone();
            for px in out.chunks_exact_mut(4) {
                let (r, g, b) = (px[0] as f32, px[1] as f32, px[2] as f32);
                let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
                let grey = 0.30 * r + 0.59 * g + 0.11 * b;
                let k = 0.66 * (1.0 - 0.75 * if hi > 0.0 { (hi - lo) / hi } else { 0.0 });
                for (c, v) in px.iter_mut().zip([r, g, b]) {
                    *c = ((grey + (v - grey) * 0.12) * k) as u8;
                }
                px[2] = (px[2] as f32 * 1.06).min(255.0) as u8;
            }
            let tex = |tag: &str, data: &[u8]| ctx.load_texture(format!("tube-{name}-{tag}"), egui::ColorImage::from_rgba_unmultiplied([w, h], data), egui::TextureOptions::LINEAR);
            Photo { lit: tex("lit", &rgba), cold: tex("cold", &out), aspect: w as f32 / h as f32 }
        })
        .collect();
    let p = Photos(Arc::new(all));
    ctx.data_mut(|d| d.insert_temp(id, p.clone()));
    p
}

/// An 8-bit RGBA PNG as (width, height, pixels).
pub(crate) fn decode(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    (info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight).then(|| (info.width as usize, info.height as usize, buf))
}

/// What the stage is doing, in a word.
fn mood(tube: &Tube) -> &'static str {
    match tube.drive_db {
        _ if !tube.on => "Standby",
        d if d < 4.0 => "Clean",
        d if d < 10.0 => "Warm",
        d if d < 17.0 => "Pushed",
        _ => "Cranked",
    }
}

/// How tall each kind stands in the window, and how much room it takes along the deck.
fn stands(kind: TubeKind) -> (f32, f32) {
    match kind {
        TubeKind::Ax7 => (104.0, 70.0),
        TubeKind::El34 => (160.0, 80.0),
        TubeKind::Kt88 => (164.0, 98.0),
        TubeKind::B300 => (170.0, 98.0),
    }
}

/// The window. `level_db` is the peak coming out of the amp, so the tube answers the playing.
/// Gives the kind of tube that was clicked, if one was.
pub fn show(ui: &mut Ui, t: &Theme, tube: &Tube, level_db: f32) -> Option<TubeKind> {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 214.0), Sense::hover());
    let p = ui.painter().with_clip_rect(r);
    crate::fl::lcd_at(&p, t, r, true);
    let ctx = ui.ctx().clone();
    let art = photos(&ctx);
    // Tubes take a moment to warm up and a little longer to go dark; a tube just put in the
    // socket warms up from cold.
    let warm_id = ui.scope_id().with(("tube-warm", tube.kind as u8));
    let warm = ctx.animate_bool_with_time_and_easing(warm_id, tube.on, 1.6, egui::emath::easing::cubic_out);
    // The playing, smoothed: quick up, slower down.
    let id = ui.scope_id().with("tube-level");
    let now = ((level_db + 42.0) / 42.0).clamp(0.0, 1.0);
    let was: f32 = ctx.data(|d| d.get_temp(id)).unwrap_or(0.0);
    let level = was + (now - was) * if now > was { 0.5 } else { 0.08 };
    ctx.data_mut(|d| d.insert_temp(id, level));
    if tube.on && (level > 0.005 || (level - now).abs() > 0.005) {
        ctx.request_repaint();
    }
    let drive = (tube.drive_db / 24.0).clamp(0.0, 1.0);
    // Hard picking brightens a stiff stage and dims a saggy one (its supply gives).
    let heat = (warm * (0.5 + 0.38 * drive + level * (0.22 - 0.5 * tube.sag))).clamp(0.0, 1.0);
    // Bias: amber when smooth, towards red when gritty.
    let hot = mix(Color32::from_rgb(0xff, 0xb4, 0x4e), Color32::from_rgb(0xff, 0x6a, 0x34), tube.bias.clamp(0.0, 1.0));
    let blue = warm * ((drive - 0.55) / 0.45).clamp(0.0, 1.0) * (0.08 + 0.12 * level);

    // The deck the tubes stand on, across the bottom of the window, with their names on it.
    let deck = Rect::from_min_max(Pos2::new(r.left() + 1.0, r.bottom() - 26.0), Pos2::new(r.right() - 1.0, r.bottom() - 1.0));
    p.rect_filled(deck, CornerRadius::ZERO, mix(t.lcd, t.dim, 0.10));
    p.line_segment([deck.left_top(), deck.right_top()], Stroke::new(1.0, white(0.10)));

    // The four, right to left from the right edge; their pins sink a little into the deck.
    let mut picked = None;
    let mut x = r.right() - 22.0;
    let mut leftmost = x;
    for (i, kind) in TubeKind::ALL.into_iter().enumerate().rev() {
        let (h, room) = stands(kind);
        let slot = Rect::from_min_max(Pos2::new(x - room, r.top() + 6.0), Pos2::new(x, r.bottom() - 1.0));
        x -= room;
        leftmost = x;
        let photo = &art.0[i];
        let foot = Pos2::new(slot.center().x, deck.top() + 5.0);
        let body = Rect::from_min_max(Pos2::new(foot.x - h * photo.aspect / 2.0, foot.y - h), Pos2::new(foot.x + h * photo.aspect / 2.0, foot.y));
        let resp = ui.interact(slot, ui.scope_id().with(("tube-kind", i)), Sense::click()).on_hover_text(kind.voice());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() && kind != tube.kind {
            picked = Some(kind);
        }
        let mine = kind == tube.kind;
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let centre = Pos2::new(foot.x, body.top() + h * 0.48);
        if mine {
            // Its light on the face behind it and on the deck under it.
            glow(&p, centre, body.width() * 1.5, h * 0.72, hot.gamma_multiply(0.40 * heat));
            glow(&p, Pos2::new(foot.x, deck.top() + 6.0), body.width() * 0.95, 8.0, hot.gamma_multiply(0.45 * heat));
        }
        let shade = if mine { 255 } else if resp.hovered() { 215 } else { 135 };
        p.image(photo.cold.id(), body, uv, Color32::from_gray(shade));
        if mine {
            p.image(photo.lit.id(), body, uv, white(warm * (0.45 + 0.55 * heat)));
            // The bloom in front of the glass, and the haze of a tube driven hard.
            glow(&p, centre, body.width() * 0.6, h * 0.34, hot.gamma_multiply(0.30 * heat * heat));
            glow(&p, centre, body.width() * 0.5, h * 0.26, Color32::from_rgb(0x78, 0x9a, 0xff).gamma_multiply(blue));
        }
        // Its name on the deck, with a lamp for the one in use.
        let name = Pos2::new(foot.x + 5.0, deck.bottom() - 9.0);
        let ink = if mine { mix(t.lt, hot, 0.5 * warm) } else if resp.hovered() { t.lt } else { mix(t.lt, t.lcd, 0.5) };
        let g = p.text(name, Align2::CENTER_CENTER, kind.label(), fonts::bold(10.0), ink);
        crate::hw::led(&p, Pos2::new(g.left() - 8.0, name.y), 2.5, hot, mine && tube.on);
    }

    // Left: what it is and what it is doing, as on the amp's display.
    let x = r.left() + 16.0;
    let ink = mix(t.lt, hot, 0.35 * heat);
    let text = p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(leftmost - 8.0, r.bottom())));
    text.text(Pos2::new(x, r.top() + 20.0), Align2::LEFT_CENTER, format!("POWER STAGE · {}", tube.kind.label()), fonts::bold(10.0), t.dim);
    text.text(Pos2::new(x, r.top() + 54.0), Align2::LEFT_CENTER, mood(tube), fonts::heading(30.0), if tube.on { ink } else { mix(t.lt, t.lcd, 0.55) });
    text.text(Pos2::new(x, r.top() + 86.0), Align2::LEFT_CENTER, tube.kind.voice(), fonts::ui(12.0), mix(t.lt, t.lcd, 0.2));
    let line = if tube.on {
        format!("DRIVE {:+.1} DB  ·  BIAS {:.0}  ·  SAG {:.0}  ·  BODY {:+.1} DB", tube.drive_db, tube.bias * 100.0, tube.sag * 100.0, tube.body_db)
    } else {
        "HEATERS OFF  ·  THE GUITAR PASSES STRAIGHT TO THE CAB".to_string()
    };
    text.text(Pos2::new(x, r.top() + 110.0), Align2::LEFT_CENTER, line, fonts::mono_medium(10.0), mix(t.lt, t.lcd, 0.35));
    text.text(Pos2::new(x, deck.bottom() - 9.0), Align2::LEFT_CENTER, "CLICK A TUBE TO CHANGE THE VOICE", fonts::bold(9.0), mix(t.lt, t.lcd, 0.55));
    picked
}
