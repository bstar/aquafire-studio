//! The shared controls: buttons, segmented controls, cards, M/S buttons, badges, readouts.
//! Each draws in the app's look (`fl`, docs/design/BASELINE.md › Styling), in plugins too.

use crate::fl::{self, Face};
use crate::fonts;
use crate::theme::Theme;
use eframe::egui::{
    self, Color32, CornerRadius, Margin, Response, Sense, Stroke, Ui, Vec2,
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
    fl_button(ui, t, text, primary.then_some(true), Face::Up, fl_h(h))
}

/// The app's button heights: 30 for the big ones, 26 normally, 22 small.
pub fn fl_h(h: f32) -> f32 {
    if h >= 40.0 {
        30.0
    } else if h >= 30.0 {
        26.0
    } else {
        22.0
    }
}

/// A bevelled button `h` tall. `led` puts an LED before the label (lit or dark); `face` is
/// how it sits: `Up`, held in (`On`), or `Off` when it can't be used.
pub fn fl_button(ui: &mut Ui, t: &Theme, text: &str, led: Option<bool>, face: Face, h: f32) -> Response {
    let enabled = ui.is_enabled() && face != Face::Off;
    let face = if enabled { face } else { Face::Off };
    let size = if h < 24.0 { 11.0 } else { 12.0 };
    let g = ui.painter().layout_no_wrap(text.to_string(), fonts::semi(size), fl::ink(t, face));
    let led_w = if led.is_some() { 15.0 } else { 0.0 };
    let pad = if h < 24.0 { 8.0 } else { 10.0 };
    // In a window's title strip a button is 16 tall, so the strip keeps its height.
    let strip = ui.max_rect().height() <= 22.0 && ui.ctx().data(|d| d.get_temp::<f32>(title_mark_id())).is_some_and(|y| (ui.max_rect().center().y - y).abs() < 3.0);
    let h = if strip { h.min(16.0) } else { h };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + pad * 2.0 + led_w, h), if enabled { Sense::click() } else { Sense::hover() });
    if ui.is_rect_visible(rect) {
        let f = if face == Face::Up && resp.is_pointer_button_down_on() { Face::On } else { face };
        fl_face(ui.painter(), t, rect, &g, led, f, enabled && resp.hovered());
    }
    resp
}

/// Draws a button's face with its LED and label centred in `rect`.
fn fl_face(p: &egui::Painter, t: &Theme, rect: egui::Rect, g: &std::sync::Arc<egui::Galley>, led: Option<bool>, face: Face, hovered: bool) {
    fl::button(p, t, rect, fl::R, face, hovered);
    let led_w = if led.is_some() { 15.0 } else { 0.0 };
    let x0 = rect.center().x - (g.size().x + led_w) / 2.0;
    if let Some(on) = led {
        fl::led(p, t, egui::pos2(x0 + 4.5, rect.center().y), t.ok, on);
    }
    p.galley_with_override_text_color(egui::pos2(x0 + led_w, rect.center().y - g.size().y / 2.0), g.clone(), fl::ink(t, face));
}

/// A row of controls in a recessed well: `pad` inside, `gap` between them.
pub fn group<R>(ui: &mut Ui, t: &Theme, pad: Vec2, gap: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let bg = ui.painter().add(egui::Shape::Noop);
    let out = egui::Frame::new().inner_margin(Margin::symmetric(pad.x as i8, pad.y as i8)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = gap;
        add(ui)
    });
    ui.painter().set(bg, egui::Shape::Vec(fl::well(t, out.response.rect)));
    out.inner
}

/// A row in a menu or a chip in a row of choices: the current one is orange with ink text.
pub fn menu_item(ui: &mut Ui, t: &Theme, selected: bool, text: impl Into<String>) -> Response {
    let g = ui.painter().layout_no_wrap(text.into(), fonts::ui(13.0), t.text);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 16.0, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, CornerRadius::same(3), t.accent);
        } else if resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(3), t.b1);
        }
        p.galley_with_override_text_color(egui::pos2(rect.left() + 8.0, rect.center().y - g.size().y / 2.0), g, if selected { t.ink } else { t.text });
    }
    resp
}

/// A toggle: a pill switch, filled with `color` while on, and a label.
pub fn toggle(ui: &mut Ui, t: &Theme, text: &str, on: bool, color: Color32) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), fonts::semi(12.0), t.text);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 40.0, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let pill = egui::Rect::from_min_size(egui::pos2(rect.left() + 2.0, rect.center().y - 7.5), Vec2::new(28.0, 15.0));
        let k = ui.ctx().animate_bool_with_time(resp.id, on, 0.1);
        p.rect_filled(pill.expand(1.0), CornerRadius::same(9), t.c0);
        p.rect_filled(pill, CornerRadius::same(8), crate::theme::mix(t.c2, color, k));
        let c = egui::pos2(pill.left() + 7.5 + 13.0 * k, pill.center().y);
        p.circle_filled(c + Vec2::new(0.0, 1.0), 5.5, Color32::from_black_alpha(90));
        p.circle_filled(c, 5.5, if on || resp.hovered() { t.bright } else { t.dim });
        let ink = if resp.hovered() { t.bright } else { t.text };
        p.galley_with_override_text_color(egui::pos2(rect.left() + 37.0, rect.center().y - g.size().y / 2.0), g, ink);
    }
    resp
}

/// A button for something destructive: red label; filled red while it waits for the
/// confirming click.
pub fn danger_button(ui: &mut Ui, t: &Theme, text: &str, armed: bool) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), fonts::semi(12.0), t.rec);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 20.0, 26.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let face = if armed { Face::Tint(t.rec) } else if resp.is_pointer_button_down_on() { Face::On } else { Face::Up };
        fl::button(ui.painter(), t, rect, fl::R, face, resp.hovered());
        let ink = if armed { t.ink } else { t.rec };
        ui.painter().galley_with_override_text_color(egui::pos2(rect.center().x - g.size().x / 2.0, rect.center().y - g.size().y / 2.0), g, ink);
    }
    resp
}

/// A disabled-looking pill for things that arrive in a later milestone.
pub fn pill_later(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    fl_button(ui, t, text, None, Face::Off, 26.0)
}

/// A hardware button: `led` None has no LED, Some(on) has one lit or dark at the left.
/// `held` draws it pressed in (a selected segment, a toggle that is on). `h` is the face height;
/// the ledge is added below it.
pub fn hw_button(ui: &mut Ui, t: &Theme, text: &str, led: Option<bool>, held: bool, h: f32, enabled: bool) -> Response {
    let face = if !enabled { Face::Off } else if held { Face::On } else { Face::Up };
    fl_button(ui, t, text, led.filter(|_| !held), face, fl_h(h))
}

/// A toggle in the hardware look: a button with an LED, held in while on.
pub fn hw_toggle(ui: &mut Ui, t: &Theme, text: &str, on: bool, _h: f32) -> bool {
    toggle(ui, t, text.trim_start_matches("✓ "), on, t.ok).clicked()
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
    fl_segmented(ui, t, items, selected, fl_h(h), fill, false)
}

/// The mode tabs: equal buttons in a well, the current one held in with an orange line along
/// its bottom.
pub fn tabs(ui: &mut Ui, t: &Theme, items: &[&str], selected: usize, h: f32) -> Option<usize> {
    fl_segmented(ui, t, items, selected, h, true, true)
}

/// Buttons 3 px apart in a well (4 px padding); the selected one is held in.
fn fl_segmented(ui: &mut Ui, t: &Theme, items: &[&str], selected: usize, h: f32, fill: bool, underline: bool) -> Option<usize> {
    const PAD: f32 = 4.0;
    const GAP: f32 = 3.0;
    let size = if h < 24.0 { 11.0 } else { 12.0 };
    let n = items.len() as f32;
    let galleys: Vec<_> = items.iter().map(|it| ui.painter().layout_no_wrap(it.to_string(), fonts::semi(size), t.text)).collect();
    let natural: Vec<f32> = galleys.iter().map(|g| (g.size().x + 20.0).max(h + 2.0)).collect();
    let total_w = if fill { ui.available_width() } else { natural.iter().sum::<f32>() + GAP * (n - 1.0) + PAD * 2.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h + PAD * 2.0), Sense::hover());
    fl::well_at(ui.painter(), t, rect);
    let even = ((total_w - PAD * 2.0 - GAP * (n - 1.0)) / n).max(24.0);
    let mut clicked = None;
    let mut x = rect.left() + PAD;
    for (i, it) in items.iter().enumerate() {
        let w = if fill { even } else { natural[i] };
        let r = egui::Rect::from_min_size(egui::pos2(x, rect.top() + PAD), Vec2::new(w, h));
        let resp = ui.interact(r, ui.make_persistent_id(("segmented", *it, i)), Sense::click());
        let on = i == selected;
        let face = if on || resp.is_pointer_button_down_on() { Face::On } else { Face::Up };
        fl_face(ui.painter(), t, r, &galleys[i], None, face, resp.hovered());
        if on && underline {
            ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(r.left() + 2.0, r.bottom() - 3.0), egui::pos2(r.right() - 2.0, r.bottom() - 1.0)), CornerRadius::ZERO, t.accent);
        }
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
    egui::Id::unique("aquafire_studio_card_rects")
}

pub fn card<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    let (r, inner) = window(ui, t, Margin { left: 12, right: 12, top: 1, bottom: 12 }, add);
    ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Vec<egui::Rect>>(card_rects_id()).push(r));
    inner
}

fn title_mark_id() -> egui::Id {
    egui::Id::unique("aquafire_studio_card_title_y")
}

/// A window in the app's look: `panel` body with an edge; the row that holds its
/// `card_title` becomes the title strip. Returns its rect.
pub fn window<R>(ui: &mut Ui, t: &Theme, margin: Margin, add: impl FnOnce(&mut Ui) -> R) -> (egui::Rect, R) {
    let bg = ui.painter().add(egui::Shape::Noop);
    ui.ctx().data_mut(|d| {
        d.remove::<f32>(title_mark_id());
        d.remove::<bool>(folded_mark_id());
    });
    // Laid out by hand (not a Frame) so a folded window can end right under its title strip.
    let at = ui.cursor().min;
    let w = ui.available_width();
    let inner = egui::Rect::from_min_max(at + Vec2::new(margin.left as f32, margin.top as f32), egui::pos2(at.x + w - margin.right as f32, f32::INFINITY));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    child.set_width(inner.width());
    child.spacing_mut().item_spacing.y = 10.0;
    child.spacing_mut().interact_size.y = 20.0;
    let out = add(&mut child);
    let folded = ui.ctx().data_mut(|d| d.remove_temp::<bool>(folded_mark_id())).unwrap_or(false);
    let bottom = child.min_rect().bottom() + if folded { margin.top as f32 } else { margin.bottom as f32 };
    let r = egui::Rect::from_min_max(at, egui::pos2(at.x + w, bottom));
    ui.allocate_rect(r, Sense::hover());
    // The strip is as far below the title's centre as the window's top is above it.
    let strip = ui.ctx().data_mut(|d| d.remove_temp::<f32>(title_mark_id())).map(|cy| (2.0 * cy - r.top()).min(r.bottom()));
    ui.painter().set(bg, egui::Shape::Vec(fl::window(t, r, strip)));
    (r, out)
}

fn folded_mark_id() -> egui::Id {
    egui::Id::unique("aquafire_studio_card_folded")
}

/// Which cards are folded or opened by hand, by title (lower case); cards not in it are as
/// their `open` default says. The app keeps it with its settings.
pub fn folds_id() -> egui::Id {
    egui::Id::unique("aquafire_studio_card_folds")
}

/// True right after a folded card's title row: the card's body returns without drawing.
pub fn folded(ui: &Ui) -> bool {
    ui.ctx().data(|d| d.get_temp::<bool>(folded_mark_id())).unwrap_or(false)
}

pub type Folds = std::collections::BTreeMap<String, bool>;

/// A card's title that folds the card: a chevron and the title, clicked to fold or open.
/// Returns whether the card is open; a folded card draws nothing below its title row.
pub fn card_fold(ui: &mut Ui, t: &Theme, text: &str, open_default: bool) -> bool {
    let key = text.to_lowercase();
    let mut open = ui.ctx().data(|d| d.get_temp::<Folds>(folds_id())).and_then(|f| f.get(&key).copied()).unwrap_or(open_default);
    let g = fl::caps(ui.painter(), text, 11.0, t.text);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(14.0 + g.size().x, 20.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if open { "Fold this card" } else { "Open this card" });
    if resp.clicked() {
        open = !open;
        ui.ctx().data_mut(|d| {
            let f = d.get_temp_mut_or_default::<Folds>(folds_id());
            if open == open_default { f.remove(&key) } else { f.insert(key, open) };
        });
    }
    // The chevron: down when open, right when folded.
    let c = egui::pos2(rect.left() + 4.0, rect.center().y);
    let ink = if resp.hovered() { t.bright } else { t.dim };
    let pts = if open { vec![c + Vec2::new(-3.5, -2.0), c + Vec2::new(3.5, -2.0), c + Vec2::new(0.0, 2.5)] } else { vec![c + Vec2::new(-2.0, -3.5), c + Vec2::new(2.5, 0.0), c + Vec2::new(-2.0, 3.5)] };
    ui.painter().add(egui::Shape::convex_polygon(pts, ink, egui::Stroke::NONE));
    ui.painter().galley(egui::pos2(rect.left() + 14.0, rect.center().y - g.size().y / 2.0), g, t.text);
    ui.ctx().data_mut(|d| {
        d.insert_temp(title_mark_id(), rect.center().y);
        d.insert_temp(folded_mark_id(), !open);
    });
    open
}

/// An inner well (`bg` fill, radius 10).
pub fn well<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    let bg = ui.painter().add(egui::Shape::Noop);
    let out = egui::Frame::new().inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
    ui.painter().set(bg, egui::Shape::Vec(fl::field(t, out.response.rect)));
    out.inner
}

pub fn card_title(ui: &mut Ui, t: &Theme, text: &str) {
    // 11 px bold caps in a 20 px row; the window it is in draws its title strip around the row.
    let g = fl::caps(ui.painter(), text, 11.0, t.text);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(g.size().x, 20.0), Sense::hover());
    ui.painter().galley(egui::pos2(rect.left(), rect.center().y - g.size().y / 2.0), g, t.text);
    ui.ctx().data_mut(|d| d.insert_temp(title_mark_id(), rect.center().y));
}

/// A small upper-case badge ("ON THE GRID", "RECORDING").
pub fn badge(ui: &mut Ui, text: &str, fill: Color32, fg: Color32) {
    let t = &crate::theme::FL;
    // An LED and a caption in the more vivid of its two colours; a grey badge has no LED.
    let chroma = |c: Color32| c.r().max(c.g()).max(c.b()) as i32 - c.r().min(c.g()).min(c.b()) as i32;
    let color = if chroma(fg) > chroma(fill) { fg } else { fill };
    let plain = chroma(color) < 40;
    let color = if plain { t.dim } else { color };
    let g = fl::caps(ui.painter(), text, 10.0, color);
    let led_w = if plain { 0.0 } else { 14.0 };
    let h = ui.spacing().interact_size.y.max(g.size().y);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(led_w + g.size().x, h), Sense::hover());
    let p = ui.painter();
    if !plain {
        fl::led(p, t, egui::pos2(rect.left() + 4.5, rect.center().y), color, true);
    }
    p.galley(egui::pos2(rect.left() + led_w, rect.center().y - g.size().y / 2.0), g, color);
}

/// The M/S/R square buttons on a track header (22×20, radius 5).
pub fn square(ui: &mut Ui, t: &Theme, text: &str, on: bool, on_color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(19.0, 16.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let face = if on { Face::Tint(on_color) } else if resp.is_pointer_button_down_on() { Face::On } else { Face::Up };
        fl::button(ui.painter(), t, rect, 3.0, face, resp.hovered());
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, fonts::bold(10.0), if on { t.ink } else { t.text });
    }
    resp
}

/// A dark readout 42 tall: a caption over a mono value. Clickable.
pub fn readout(ui: &mut Ui, t: &Theme, label: &str, value: &str, value_color: Color32, tip: &str) -> Response {
    readout_with(ui, t, label, value, value_color, None, false, tip)
}

/// A readout as wide as `widest` whatever its value is, so a changing number never moves or
/// resizes what is next to it.
pub fn readout_fixed(ui: &mut Ui, t: &Theme, label: &str, value: &str, value_color: Color32, widest: &str, tip: &str) -> Response {
    readout_impl(ui, t, label, value, value_color, None, false, Some(widest), tip)
}

/// A readout with a second number after its value (" · 3"). `crt` gives it the CRT background.
#[allow(clippy::too_many_arguments)]
pub fn readout_with(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    value: &str,
    value_color: Color32,
    extra: Option<(&str, Color32)>,
    crt: bool,
    tip: &str,
) -> Response {
    readout_impl(ui, t, label, value, value_color, extra, crt, None, tip)
}

#[allow(clippy::too_many_arguments)]
fn readout_impl(ui: &mut Ui, t: &Theme, label: &str, value: &str, value_color: Color32, extra: Option<(&str, Color32)>, crt: bool, widest: Option<&str>, tip: &str) -> Response {
    let p = ui.painter();
    let font = fonts::mono(13.0);
    let lg = fl::caps(p, label, 10.0, t.dim);
    let vg = p.layout_no_wrap(value.to_string(), font.clone(), value_color);
    let sep = extra.map(|_| p.layout_no_wrap(" · ".into(), font.clone(), t.lt));
    let xg = extra.map(|(s, c)| p.layout_no_wrap(s.to_string(), font.clone(), c));
    // Room for the widest value, so changing numbers don't move what follows.
    let reserve = if let Some(w) = widest {
        p.layout_no_wrap(w.to_string(), font.clone(), value_color).size().x
    } else if value.ends_with("ms") { p.layout_no_wrap("≈00.0 ms".into(), font.clone(), value_color).size().x } else { 0.0 };
    let vw = vg.size().x.max(reserve) + sep.as_ref().map_or(0.0, |g| g.size().x) + xg.as_ref().map_or(0.0, |g| g.size().x.max(p.layout_no_wrap("000".into(), font, t.lt).size().x));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(lg.size().x.max(vw) + 20.0, 42.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter_at(rect.expand(1.0));
        fl::lcd_at(&p, t, rect, crt);
        let total = lg.size().y + 2.0 + vg.size().y;
        let y = rect.center().y - total / 2.0;
        let x = rect.left() + 10.0;
        let vy = y + lg.size().y + 2.0;
        p.galley(egui::pos2(x, y), lg, t.dim);
        let mut vx = x + vg.size().x;
        p.galley(egui::pos2(x, vy), vg, value_color);
        if let (Some(sg), Some(g), Some((_, c))) = (sep, xg, extra) {
            p.galley(egui::pos2(vx, vy), sg.clone(), t.lt);
            vx += sg.size().x;
            p.galley(egui::pos2(vx, vy), g, c);
        }
    }
    resp.on_hover_text(tip)
}

/// A readout drawn by hand: allocates `size`, paints the face and returns its rect.
pub fn lcd(ui: &mut Ui, t: &Theme, size: Vec2, crt: bool) -> (egui::Rect, Response) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        fl::lcd_at(ui.painter(), t, rect, crt);
    }
    (rect, resp)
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
    const TRACK_W: f32 = 140.0;
    let p = ui.painter();
    let value = if db <= off_db {
        "off".to_string()
    } else {
        format!("{:.0} dB", db)
    };
    let vcol = if db <= off_db { t.rec } else { t.text };
    let lg = fl::caps(p, label, 10.0, t.dim);
    let vg = p.layout_no_wrap(value, fonts::mono(12.0), vcol);
    let vw = p.layout_no_wrap("-00 dB".into(), fonts::mono(12.0), vcol).size().x;
    let size = Vec2::new(10.0 + lg.size().x + 9.0 + TRACK_W + 9.0 + vw + 10.0, 46.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let pp = ui.painter_at(rect.expand(2.0));
    fl::well_at(&pp, t, rect);
    let cy = rect.center().y;
    pp.galley(egui::pos2(rect.left() + 10.0, cy - lg.size().y / 2.0), lg.clone(), t.dim);
    pp.galley(egui::pos2(rect.right() - 10.0 - vg.size().x, cy - vg.size().y / 2.0), vg, vcol);
    let x0 = rect.left() + 10.0 + lg.size().x + 9.0;
    let track = egui::Rect::from_min_size(egui::pos2(x0, cy - 2.5), Vec2::new(TRACK_W, 5.0));
    let pos = fader_pos(db, off_db);
    // What you are hearing, on the same scale as the fader.
    if level > 0.0 {
        let ldb = 20.0 * level.log10();
        let lp = fader_pos(ldb, off_db);
        let lcol = if level >= 0.89 { t.rec } else { t.ok };
        pp.rect_filled(egui::Rect::from_min_size(egui::pos2(track.left(), track.bottom() + 6.0), Vec2::new(TRACK_W * lp, 2.0)), CornerRadius::ZERO, lcol);
    }
    fl::slider(&pp, t, track, 0.0, pos, t.accent, 5.0, Vec2::new(7.0, 15.0));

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
    let p = ui.painter_at(rect.expand(12.0));
    let hovered = resp.hovered();
    // Lit (playing, recording): held in, the glyph in its colour with a glow.
    let lit = fill != t.raised;
    let face = if lit || resp.is_pointer_button_down_on() { Face::On } else { Face::Up };
    fl::button(&p, t, rect, 5.0, face, hovered);
    let ink = if lit { fill } else { fg };
    if lit {
        fl::glow(&p, rect.center(), rect.height() * 0.42, fill);
    }
    draw_glyph(&p, rect, ink, glyph);
    resp.on_hover_text(tip)
}

/// A line icon for a captioned toolbar button.
#[derive(Clone, Copy)]
pub enum Icon {
    Click,
    Repeat,
    Tuner,
}

/// A toolbar button 38 tall: a 15 px line icon over a 10 px caption; held in and orange
/// while `on`.
pub fn caption_button(ui: &mut Ui, t: &Theme, icon: Icon, caption: &str, on: bool, tip: &str) -> Response {
    let g = fl::spaced(ui.painter(), caption, fonts::semi(10.0), t.text, 0.4);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x.max(15.0) + 18.0, 38.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let face = if on || resp.is_pointer_button_down_on() { Face::On } else { Face::Up };
        fl::button(p, t, rect, fl::R, face, resp.hovered());
        let ink = fl::ink(t, face);
        // Icon (15) + 2 + caption, centred as a block.
        let top = rect.center().y - (15.0 + 2.0 + g.size().y) / 2.0;
        let o = egui::pos2(rect.center().x - 7.5, top);
        let k = 15.0 / 14.0;
        let at = |x: f32, y: f32| egui::pos2(o.x + x * k, o.y + y * k);
        let pen = Stroke::new(1.3, ink);
        let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| -> Vec<egui::Pos2> {
            (0..=8).map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / 8.0).to_radians();
                at(cx + r * a.cos(), cy + r * a.sin())
            }).collect()
        };
        match icon {
            Icon::Click => {
                p.add(egui::Shape::closed_line(vec![at(4.5, 12.5), at(9.5, 12.5), at(8.0, 2.0), at(6.0, 2.0)], pen));
                p.line_segment([at(7.0, 9.0), at(10.5, 4.0)], pen);
            }
            Icon::Repeat => {
                let mut a = vec![at(3.0, 6.0)];
                a.extend(arc(5.0, 5.0, 2.0, 180.0, 270.0));
                a.push(at(11.0, 3.0));
                p.add(egui::Shape::line(a, pen));
                p.add(egui::Shape::line(vec![at(9.0, 1.0), at(11.0, 3.0), at(9.0, 5.0)], pen));
                let mut b = vec![at(11.0, 8.0)];
                b.extend(arc(9.0, 9.0, 2.0, 0.0, 90.0));
                b.push(at(3.0, 11.0));
                p.add(egui::Shape::line(b, pen));
                p.add(egui::Shape::line(vec![at(5.0, 13.0), at(3.0, 11.0), at(5.0, 9.0)], pen));
            }
            Icon::Tuner => {
                let mut a = vec![at(4.5, 1.5)];
                a.extend(arc(7.0, 5.5, 2.5, 180.0, 0.0));
                a.push(at(9.5, 1.5));
                p.add(egui::Shape::line(a, pen));
                p.line_segment([at(7.0, 8.0), at(7.0, 13.0)], pen);
            }
        }
        p.galley_with_override_text_color(egui::pos2(rect.center().x - g.size().x / 2.0, top + 17.0), g, ink);
    }
    resp.on_hover_text(tip)
}

fn draw_glyph(p: &egui::Painter, rect: egui::Rect, fg: Color32, glyph: Glyph) {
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
}

#[derive(Clone, Copy)]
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

/// A right-click menu with something to type in. egui's own menus close on any click,
/// one inside them too, so a click into a text field shut the menu before a letter was
/// typed. This one closes on a click outside, on Escape, or when its content calls
/// `ui.close()`: every button in it must.
pub fn typing_context_menu(resp: &Response, add: impl FnOnce(&mut Ui)) {
    egui::Popup::context_menu(resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(add);
}

/// A menu button whose menu has something to type in (see [`typing_context_menu`]).
pub fn typing_menu_button(ui: &mut Ui, text: egui::RichText, add: impl FnOnce(&mut Ui)) -> Response {
    egui::containers::menu::MenuButton::new(text)
        .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
        .ui(ui, add)
        .0
}
