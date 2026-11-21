//! The baseline's controls: pills, segmented controls, cards, M/S buttons, badges.
//! Sizes and radii are from docs/design/BASELINE.md › Styling.

use crate::fonts;
use crate::theme::Theme;
use eframe::egui::{
    self, Color32, CornerRadius, Margin, Response, RichText, Sense, Stroke, Ui, Vec2,
};

/// Secondary pill (34 tall, radius 8, `raised` fill, `line` border).
pub fn pill(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    pill_sized(ui, t, text, false, 34.0)
}

/// Primary pill (`accent` fill, `bg` text).
pub fn pill_accent(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    pill_sized(ui, t, text, true, 34.0)
}

pub fn pill_small(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    pill_sized(ui, t, text, false, 28.0)
}

pub fn pill_sized(ui: &mut Ui, t: &Theme, text: &str, primary: bool, h: f32) -> Response {
    let (fill, fg, stroke) = if primary {
        (t.accent, t.bg, Stroke::NONE)
    } else {
        (t.raised, t.text, Stroke::new(1.0, t.line))
    };
    let size = if h < 30.0 { 12.0 } else { 13.0 };
    ui.add(
        egui::Button::new(RichText::new(text).font(fonts::semi(size)).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(0.0, h)),
    )
}

/// A disabled-looking pill for things that arrive in a later milestone.
pub fn pill_later(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    ui.add_enabled(
        false,
        egui::Button::new(RichText::new(text).font(fonts::semi(13.0)).color(t.dim))
            .fill(t.panel)
            .stroke(Stroke::new(1.0, t.line))
            .corner_radius(CornerRadius::same(8))
            .min_size(Vec2::new(0.0, 34.0)),
    )
}

/// Segmented control: a `bg` well with 4 px padding; the selected segment is accent-filled.
/// Returns the index clicked this frame.
pub fn segmented(
    ui: &mut Ui,
    t: &Theme,
    items: &[&str],
    selected: usize,
    h: f32,
    fill: bool,
) -> Option<usize> {
    // Laid out by hand at an exact size (h + 2×4 px) so it lines up with everything else in a
    // row: an egui Frame around buttons grows by the buttons' own padding.
    const PAD: f32 = 4.0;
    const GAP: f32 = 4.0;
    let font = fonts::semi(if h >= 40.0 { 14.0 } else { 13.0 });
    let galleys: Vec<_> = items
        .iter()
        .map(|it| {
            ui.painter()
                .layout_no_wrap(it.to_string(), font.clone(), t.dim)
        })
        .collect();
    let n = items.len() as f32;
    let natural: Vec<f32> = galleys.iter().map(|g| g.size().x + 28.0).collect();
    let total_w = if fill {
        ui.available_width()
    } else {
        natural.iter().sum::<f32>() + GAP * (n - 1.0) + PAD * 2.0
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h + PAD * 2.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(10), t.bg);
    let even = ((total_w - PAD * 2.0 - GAP * (n - 1.0)) / n).max(40.0);
    let mut clicked = None;
    let mut x = rect.left() + PAD;
    for (i, it) in items.iter().enumerate() {
        let w = if fill { even } else { natural[i] };
        let r = egui::Rect::from_min_size(egui::pos2(x, rect.top() + PAD), Vec2::new(w, h));
        let resp = ui.interact(
            r,
            ui.make_persistent_id(("segmented", *it, i)),
            Sense::click(),
        );
        let on = i == selected;
        let bg = if on {
            t.accent
        } else if resp.hovered() {
            crate::theme::mix(t.bg, t.bright, 0.06)
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(r, CornerRadius::same(8), bg);
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            *it,
            font.clone(),
            if on { t.bg } else { t.dim },
        );
        if resp.clicked() {
            clicked = Some(i);
        }
        x += w + GAP;
    }
    clicked
}

/// A card: `panel` fill, 1 px `line` border, radius 14, padding 16×20.
/// Where the inspector's cards were drawn this frame (screen rects), so the column can line its
/// border with the assistant up with card edges and round off cards cut by scrolling.
pub fn card_rects_id() -> egui::Id {
    egui::Id::unique("starfire_card_rects")
}

pub fn card<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    let out = egui::Frame::new()
        .fill(t.panel)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 12.0;
            add(ui)
        });
    let r = out.response.rect;
    ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Vec<egui::Rect>>(card_rects_id()).push(r));
    out.inner
}

/// An inner well (`bg` fill, radius 10).
pub fn well<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(t.bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn card_title(ui: &mut Ui, t: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(fonts::heading(18.0))
            .color(t.bright),
    );
}

/// A small upper-case badge ("ON THE GRID", "RECORDING").
pub fn badge(ui: &mut Ui, text: &str, fill: Color32, fg: Color32) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(fonts::semi(11.0))
                    .color(fg)
                    .extra_letter_spacing(1.2),
            );
        });
}

/// The M/S/R square buttons on a track header (22×20, radius 5).
pub fn square(ui: &mut Ui, t: &Theme, text: &str, on: bool, on_color: Color32) -> Response {
    let (fill, fg, stroke) = if on {
        (on_color, t.bg, on_color)
    } else {
        (t.raised, t.dim, t.line)
    };
    ui.spacing_mut().button_padding = Vec2::new(2.0, 1.0);
    ui.add(
        egui::Button::new(RichText::new(text).font(fonts::mono(10.0)).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(22.0, 20.0)),
    )
}

/// An icon button (transport): `raised` square with a painted glyph.
/// One line of text in a box as tall as the row, centred vertically: unlike a label, its
/// position doesn't depend on the font's line height, so mixed sizes line up.
/// `min_w` reserves width so changing numbers don't shift the layout.
pub fn centered_text(
    ui: &mut Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    min_w: f32,
) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let h = ui.available_height().max(g.size().y);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x.max(min_w), h), Sense::hover());
    let x = if ui.layout().prefer_right_to_left() {
        rect.right() - g.size().x
    } else {
        rect.left()
    };
    ui.painter()
        .galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, color);
    resp
}

/// A 40 px status box: small caps label on the left, a mono value on the right. Clickable.
pub fn readout(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    value: &str,
    value_color: Color32,
    tip: &str,
) -> Response {
    let p = ui.painter();
    let lg = p.layout_no_wrap(label.to_string(), fonts::semi(11.0), t.dim);
    let vg = p.layout_no_wrap(value.to_string(), fonts::mono_medium(15.0), value_color);
    let reserve = p
        .layout_no_wrap("00.0 ms".into(), fonts::mono_medium(15.0), value_color)
        .size()
        .x;
    let vw = vg
        .size()
        .x
        .max(if value.ends_with("ms") { reserve } else { 0.0 });
    let size = Vec2::new(14.0 + lg.size().x + 10.0 + vw + 14.0, 40.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    let fill = if resp.hovered() {
        crate::theme::mix(t.raised, t.bright, 0.06)
    } else {
        t.raised
    };
    p.rect_filled(rect, CornerRadius::same(10), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, t.line),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    p.galley(
        egui::pos2(rect.left() + 14.0, cy - lg.size().y / 2.0),
        lg,
        t.dim,
    );
    p.galley(
        egui::pos2(rect.right() - 14.0 - vg.size().x, cy - vg.size().y / 2.0),
        vg,
        value_color,
    );
    resp.on_hover_text(tip)
}

/// Fader position (0..1) for a level in dB: a square-law taper, so the top half of the travel
/// covers the useful −15..0 dB and the bottom reaches `off_db`.
pub fn fader_pos(db: f32, off_db: f32) -> f32 {
    if db <= off_db {
        0.0
    } else {
        1.0 - (db / off_db).clamp(0.0, 1.0).sqrt()
    }
}

fn fader_db(pos: f32, off_db: f32) -> f32 {
    let x = 1.0 - pos.clamp(0.0, 1.0);
    off_db * x * x
}

/// What the volume fader did this frame.
pub struct FaderEdit {
    pub db: f32,
    /// True once the gesture is over (release, click, scroll, double-click): time to save it.
    pub done: bool,
}

/// The app volume: a readout-style box (label, fader, value) with the output level drawn under
/// the fader. Drag or click to set, scroll for 1 dB steps, double-click for 0 dB.
pub fn volume_fader(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    db: f32,
    off_db: f32,
    level: f32,
    tip: &str,
) -> (Response, Option<FaderEdit>) {
    const TRACK_W: f32 = 150.0;
    let p = ui.painter();
    let value = if db <= off_db {
        "off".to_string()
    } else {
        format!("{:.0} dB", db)
    };
    let vcol = if db <= off_db { t.rec } else { t.bright };
    let lg = p.layout_no_wrap(label.to_string(), fonts::semi(11.0), t.dim);
    let vg = p.layout_no_wrap(value, fonts::mono_medium(15.0), vcol);
    let vw = p
        .layout_no_wrap("-00 dB".into(), fonts::mono_medium(15.0), vcol)
        .size()
        .x;
    let size = Vec2::new(14.0 + lg.size().x + 14.0 + TRACK_W + 14.0 + vw + 14.0, 40.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let pp = ui.painter_at(rect);
    let fill = if resp.hovered() || resp.dragged() {
        crate::theme::mix(t.raised, t.bright, 0.06)
    } else {
        t.raised
    };
    pp.rect_filled(rect, CornerRadius::same(10), fill);
    pp.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, t.line),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    pp.galley(
        egui::pos2(rect.left() + 14.0, cy - lg.size().y / 2.0),
        lg.clone(),
        t.dim,
    );
    pp.galley(
        egui::pos2(rect.right() - 14.0 - vg.size().x, cy - vg.size().y / 2.0),
        vg,
        vcol,
    );
    let x0 = rect.left() + 14.0 + lg.size().x + 14.0;
    let track = egui::Rect::from_min_size(egui::pos2(x0, cy - 3.0), Vec2::new(TRACK_W, 6.0));
    let pos = fader_pos(db, off_db);
    pp.rect_filled(track, CornerRadius::same(3), t.bg);
    pp.rect_filled(
        egui::Rect::from_min_max(
            track.min,
            egui::pos2(track.left() + TRACK_W * pos, track.bottom()),
        ),
        CornerRadius::same(3),
        crate::theme::mix(t.accent, t.raised, 0.35),
    );
    // What you are hearing, on the same scale as the fader.
    if level > 0.0 {
        let ldb = 20.0 * level.log10();
        let lp = fader_pos(ldb, off_db);
        let lcol = if level >= 0.89 { t.rec } else { t.ok };
        pp.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(track.left(), track.bottom() + 4.0),
                Vec2::new(TRACK_W * lp, 2.0),
            ),
            CornerRadius::same(1),
            lcol,
        );
    }
    pp.circle_filled(egui::pos2(track.left() + TRACK_W * pos, cy), 7.0, t.bright);
    pp.circle_stroke(
        egui::pos2(track.left() + TRACK_W * pos, cy),
        7.0,
        Stroke::new(1.0, t.line),
    );

    let mut edit = None;
    let from_pointer = |r: &Response| {
        r.interact_pointer_pos()
            .map(|pt| fader_db((pt.x - track.left()) / TRACK_W, off_db))
    };
    if resp.double_clicked() {
        edit = Some(FaderEdit {
            db: 0.0,
            done: true,
        });
    } else if resp.dragged() || resp.drag_started() {
        if let Some(d) = from_pointer(&resp) {
            edit = Some(FaderEdit { db: d, done: false });
        }
    } else if resp.drag_stopped() || resp.clicked() {
        if let Some(d) = from_pointer(&resp) {
            edit = Some(FaderEdit { db: d, done: true });
        } else {
            edit = Some(FaderEdit { db, done: true });
        }
    }
    if resp.hovered() {
        let steps: f32 = ui.input(|i| {
            i.events
                .iter()
                .map(|e| {
                    if let egui::Event::MouseWheel { delta, .. } = e {
                        delta.y + delta.x
                    } else {
                        0.0
                    }
                })
                .sum()
        });
        if steps != 0.0 {
            let from = if db <= off_db { off_db } else { db.round() };
            let d = (from + steps.signum()).clamp(off_db, 0.0);
            edit = Some(FaderEdit { db: d, done: true });
        }
    }
    (resp.on_hover_text(tip), edit)
}

pub fn icon_button(
    ui: &mut Ui,
    t: &Theme,
    size: Vec2,
    fill: Color32,
    fg: Color32,
    glyph: Glyph,
    tip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    let hovered = resp.hovered();
    p.rect_filled(
        rect,
        CornerRadius::same(10),
        if hovered {
            crate::theme::mix(fill, t.bright, 0.08)
        } else {
            fill
        },
    );
    if fill == t.raised {
        p.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, t.line),
            egui::StrokeKind::Inside,
        );
    }
    let c = rect.center();
    let s = rect.height().min(rect.width()) * 0.22;
    match glyph {
        Glyph::Play => {
            let pts = vec![
                egui::pos2(c.x - s * 0.8, c.y - s),
                egui::pos2(c.x + s * 1.0, c.y),
                egui::pos2(c.x - s * 0.8, c.y + s),
            ];
            p.add(egui::Shape::convex_polygon(pts, fg, Stroke::NONE));
        }
        Glyph::Stop => {
            p.rect_filled(
                egui::Rect::from_center_size(c, Vec2::splat(s * 1.7)),
                CornerRadius::same(2),
                fg,
            );
        }
        Glyph::Record => {
            p.circle_filled(c, s * 1.05, fg);
        }
        Glyph::ToStart => {
            p.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(c.x - s * 1.1, c.y - s),
                    Vec2::new(s * 0.35, s * 2.0),
                ),
                CornerRadius::ZERO,
                fg,
            );
            let pts = vec![
                egui::pos2(c.x + s * 1.0, c.y - s),
                egui::pos2(c.x - s * 0.6, c.y),
                egui::pos2(c.x + s * 1.0, c.y + s),
            ];
            p.add(egui::Shape::convex_polygon(pts, fg, Stroke::NONE));
        }
        Glyph::Back | Glyph::Forward => {
            let d = if matches!(glyph, Glyph::Forward) { 1.0 } else { -1.0 };
            for off in [-0.5f32, 0.5] {
                let x = c.x + off * s * 1.1;
                let pts = vec![egui::pos2(x - d * s * 0.55, c.y - s * 0.8), egui::pos2(x + d * s * 0.55, c.y), egui::pos2(x - d * s * 0.55, c.y + s * 0.8)];
                p.add(egui::Shape::convex_polygon(pts, fg, Stroke::NONE));
            }
        }
    }
    resp.on_hover_text(tip)
}

#[derive(Clone, Copy)]
#[allow(dead_code)] // Record arrives with the Record mode (M3).
pub enum Glyph {
    Play,
    Stop,
    Record,
    ToStart,
    /// Two triangles pointing left (previous section).
    Back,
    /// Two triangles pointing right (next section).
    Forward,
}

/// The four-point star used before the command bar.
pub fn star(ui: &mut Ui, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let c = rect.center();
    let r = size * 0.46;
    let pts: Vec<egui::Pos2> = (0..10)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            let rr = if i % 2 == 0 { r } else { r * 0.45 };
            egui::pos2(c.x + rr * a.cos(), c.y + rr * a.sin())
        })
        .collect();
    let mut closed = pts.clone();
    closed.push(pts[0]);
    ui.painter()
        .add(egui::Shape::line(closed, Stroke::new(1.8, color)));
}

/// Rounds off a card that a scroll view cuts: paints `bg` over the square corners at the cut
/// (`top` edge or bottom edge of `r`, the visible part of the card) and draws the card's
/// border along that edge with rounded corners.
pub fn round_off(p: &egui::Painter, r: egui::Rect, radius: f32, top: bool, bg: Color32, line: Color32) {
    use egui::{Pos2, epaint::Mesh};
    let rad = radius.min(r.height() / 2.0).min(r.width() / 2.0);
    if rad < 1.0 {
        return;
    }
    let y = if top { r.top() } else { r.bottom() };
    let dir = if top { 1.0 } else { -1.0 };
    let steps = 10;
    for (cx, sx) in [(r.left() + rad, -1.0f32), (r.right() - rad, 1.0f32)] {
        let corner = Pos2::new(cx + sx * rad, y);
        let centre = Pos2::new(cx, y + dir * rad);
        let arc: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let a = std::f32::consts::FRAC_PI_2 * i as f32 / steps as f32;
                Pos2::new(centre.x + sx * rad * a.sin(), centre.y - dir * rad * a.cos())
            })
            .collect();
        // The bit outside the arc: a fan from the square corner.
        let mut m = Mesh::default();
        let c0 = m.vertices.len() as u32;
        m.colored_vertex(corner, bg);
        for q in &arc {
            m.colored_vertex(*q, bg);
        }
        for i in 0..steps as u32 {
            m.add_triangle(c0, c0 + 1 + i, c0 + 2 + i);
        }
        p.add(m);
        p.add(egui::Shape::line(arc, Stroke::new(1.0, line)));
    }
    p.line_segment([Pos2::new(r.left() + rad, y + dir * 0.5), Pos2::new(r.right() - rad, y + dir * 0.5)], Stroke::new(1.0, line));
}
