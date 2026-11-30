//! The Tone library's TONE3000 tab (BASELINE › Tone › Library › TONE3000): the most-downloaded
//! captures and IRs on tone3000.com, downloaded one pack at a time when the user clicks.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{caps, dim, empty_note, toggle_chip};
use crate::widgets;
use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use aquafire_studio_project::tone3000::{self as api, Kind, Page, Search, Sort, Tone};
use std::collections::HashMap;

/// What the tab remembers between frames.
#[derive(Default)]
pub struct State {
    pub query: String,
    pub sort: Sort,
    pub kind: Kind,
    pub page: u32,
}

impl State {
    pub fn search(&self) -> Search {
        Search { query: self.query.clone(), sort: self.sort, kind: self.kind, page: self.page.max(1) }
    }
}

pub struct View<'a> {
    pub signed_in: bool,
    /// While signing in: the code to check and the page that was opened.
    pub signing: Option<&'a (String, String)>,
    pub page: Option<&'a Page>,
    /// The search the page answers.
    pub shown: Option<&'a Search>,
    pub searching: bool,
    pub error: Option<&'a str>,
    /// Tone id → (models downloaded, models in the pack).
    pub have: &'a HashMap<u64, (usize, usize)>,
    /// The download running now: tone id, files done, files to get.
    pub downloading: Option<(u64, usize, usize)>,
}

pub enum Action {
    SignIn,
    SignOut,
    Search(Search),
    Download { tone: Box<Tone>, all: bool },
    Open(String),
}

const SORTS: [(&str, Sort); 3] = [("Most downloaded", Sort::Downloads), ("Trending", Sort::Trending), ("Newest", Sort::Newest)];
const KINDS: [(&str, Kind); 5] = [("Amps", Kind::Amps), ("Amp only", Kind::AmpOnly), ("Full rig", Kind::FullRig), ("Pedals", Kind::Pedals), ("Cab IRs", Kind::Cabs)];

fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub fn body(ui: &mut Ui, t: &Theme, st: &mut State, v: &View) -> Vec<Action> {
    let mut out = Vec::new();
    if !v.signed_in {
        widgets::well(ui, t, |ui| {
            if let Some((code, url)) = v.signing {
                ui.label(RichText::new("Approve Aquafire Studio in the browser tab that just opened.").font(fonts::semi(14.0)).color(t.bright));
                ui.horizontal(|ui| {
                    caps(ui, "CODE", t.dim);
                    ui.label(RichText::new(code).font(fonts::mono(16.0)).color(t.accent));
                    if widgets::pill_small(ui, t, "Open the page again").clicked() {
                        out.push(Action::Open(url.clone()));
                    }
                });
                dim(ui, t, "Waiting for TONE3000…");
            } else {
                ui.label(RichText::new("Browse the most-downloaded amp captures and cab IRs on TONE3000, and download the ones you pick straight into this album's Tone library.").font(fonts::ui(13.0)).color(t.text));
                ui.add_space(6.0);
                if widgets::pill_accent(ui, t, "Sign in to TONE3000").clicked() {
                    out.push(Action::SignIn);
                }
            }
        });
        if let Some(e) = v.error {
            ui.label(RichText::new(e).font(fonts::ui(12.0)).color(t.rec));
        }
        return out;
    }

    let mut go = false;
    ui.horizontal_wrapped(|ui| {
        for (name, k) in KINDS {
            if toggle_chip(ui, t, name, st.kind == k) && st.kind != k {
                st.kind = k;
                go = true;
            }
        }
        ui.add_space(10.0);
        for (name, s) in SORTS {
            if toggle_chip(ui, t, name, st.sort == s) && st.sort != s {
                st.sort = s;
                go = true;
            }
        }
    });
    ui.horizontal(|ui| {
        let r = ui.add(egui::TextEdit::singleline(&mut st.query).hint_text("Search TONE3000: matchless, mark iic+, plexi… (Enter)").desired_width((ui.available_width() - 120.0).max(160.0)));
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            go = true;
        }
        if widgets::pill_small(ui, t, "Search").clicked() {
            go = true;
        }
    });
    if go {
        st.page = 1;
    }
    let want = st.search();
    if go || (v.page.is_none() && !v.searching && v.error.is_none()) {
        out.push(Action::Search(want.clone()));
    }

    if let Some(e) = v.error {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(e).font(fonts::ui(12.0)).color(t.rec));
            if widgets::pill_small(ui, t, "Try again").clicked() {
                out.push(Action::Search(want.clone()));
            }
        });
    }
    let Some(page) = v.page else {
        dim(ui, t, if v.searching { "Asking TONE3000…" } else { "" });
        return out;
    };
    if page.tones.is_empty() {
        empty_note(ui, t, "Nothing on TONE3000 matches. Try a shorter search, or another kind.");
        return out;
    }
    ui.horizontal(|ui| {
        let n = v.shown.map_or(1, |s| s.page);
        dim(ui, t, &format!("{} tones · page {n} of {}{}", count(page.total), page.total_pages.max(1), if v.searching { " · loading…" } else { "" }));
        if n > 1 && widgets::pill_small(ui, t, "‹ Prev").clicked() {
            st.page = n - 1;
            out.push(Action::Search(st.search()));
        }
        if n < page.total_pages && widgets::pill_small(ui, t, "Next ›").clicked() {
            st.page = n + 1;
            out.push(Action::Search(st.search()));
        }
    });
    for tone in &page.tones {
        row(ui, t, tone, v, &mut out);
    }
    ui.horizontal(|ui| {
        dim(ui, t, "Packs download into amps/ or cabs/ with a tone3000.json keeping the creator and licence.");
        if widgets::pill_small(ui, t, "Sign out").clicked() {
            out.push(Action::SignOut);
        }
    });
    out
}

fn row(ui: &mut Ui, t: &Theme, tone: &Tone, v: &View, out: &mut Vec<Action>) {
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 50.0), Sense::click());
    let p = ui.painter();
    let have = v.have.get(&tone.id).copied();
    let busy = v.downloading.filter(|d| d.0 == tone.id);
    let hot = resp.hovered();
    if hot || have.is_some() {
        p.rect_filled(r, CornerRadius::same(10), if have.is_some() { t.raised } else { t.bg });
        p.rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0, if have.is_some() { t.ok } else { t.line }), StrokeKind::Inside);
    }
    let cols = [12.0, w * 0.50, w * 0.50 + 80.0, w * 0.50 + 150.0];
    let left = p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(r.left() + cols[1] - 10.0, r.bottom())));
    left.text(Pos2::new(r.left() + cols[0], r.top() + 16.0), Align2::LEFT_CENTER, &tone.title, fonts::semi(14.0), if have.is_some() { t.ok } else { t.bright });
    let gear = match tone.gear.as_str() {
        "amp-cab" => "full rig",
        "cab" => "cab IR",
        g => g,
    };
    let lic = if tone.non_commercial() { format!("{} · not for a sold release", tone.license) } else { tone.license.clone() };
    let sub = format!("by {} · {gear} · {lic}", tone.creator);
    left.text(Pos2::new(r.left() + cols[0], r.top() + 35.0), Align2::LEFT_CENTER, sub, fonts::ui(11.0), if tone.non_commercial() { t.orange } else { t.dim });
    p.text(Pos2::new(r.left() + cols[1], r.top() + 16.0), Align2::LEFT_CENTER, format!("↓ {}", count(tone.downloads)), fonts::mono(12.0), t.text);
    p.text(Pos2::new(r.left() + cols[1], r.top() + 35.0), Align2::LEFT_CENTER, format!("♥ {}", count(tone.favorites)), fonts::mono(11.0), t.dim);
    let files = if tone.is_ir() { format!("{} IR{}", tone.models, if tone.models == 1 { "" } else { "s" }) } else { format!("{} A2", tone.a2_models) };
    p.text(Pos2::new(r.left() + cols[2], r.center().y), Align2::LEFT_CENTER, files, fonts::mono(11.0), t.dim);
    if let Some((h, _)) = have {
        p.text(Pos2::new(r.left() + cols[3], r.center().y), Align2::LEFT_CENTER, format!("have {h}"), fonts::mono(11.0), t.ok);
    }

    // Buttons on the right: Download / Get all N / progress, and the tone's page.
    let link = Rect::from_min_size(Pos2::new(r.right() - 40.0, r.center().y - 14.0), Vec2::new(30.0, 28.0));
    let lresp = ui.interact(link, ui.make_persistent_id(("t3k_link", tone.id)), Sense::click()).on_hover_text("Open on tone3000.com");
    p.text(link.center(), Align2::CENTER_CENTER, "↗", fonts::semi(14.0), if lresp.hovered() { t.accent } else { t.dim });
    if lresp.clicked() && !tone.url.is_empty() {
        out.push(Action::Open(tone.url.clone()));
    }
    let br = Rect::from_min_size(Pos2::new(link.left() - 104.0, r.center().y - 14.0), Vec2::new(98.0, 28.0));
    let (label, enabled, all) = match (busy, have) {
        (Some((_, done, of)), _) => (format!("{done} / {of}…"), false, false),
        (None, Some((h, total))) if h < total => (format!("Get all {total}"), v.downloading.is_none(), true),
        (None, Some(_)) => ("Downloaded".to_string(), false, false),
        (None, None) => ("Download".to_string(), v.downloading.is_none(), false),
    };
    let bresp = ui.interact(br, ui.make_persistent_id(("t3k_dl", tone.id)), if enabled { Sense::click() } else { Sense::hover() });
    let (bf, bt, bl) = if !enabled { (t.raised, if busy.is_some() { t.accent } else { t.dim }, t.line) } else if bresp.hovered() { (t.accent, t.bg, t.accent) } else { (t.raised, t.text, t.line) };
    p.rect_filled(br, CornerRadius::same(8), bf);
    p.rect_stroke(br, CornerRadius::same(8), Stroke::new(1.0, bl), StrokeKind::Inside);
    p.text(br.center(), Align2::CENTER_CENTER, label, fonts::semi(12.0), bt);
    if let Some((_, done, of)) = busy {
        let f = if of == 0 { 0.0 } else { done as f32 / of as f32 };
        let bar = Rect::from_min_size(Pos2::new(br.left() + 4.0, br.bottom() - 4.0), Vec2::new((br.width() - 8.0) * f, 2.0));
        p.rect_filled(bar, CornerRadius::same(1), t.accent);
    }
    if enabled && bresp.clicked() {
        out.push(Action::Download { tone: Box::new(tone.clone()), all });
    }
    if !tone.is_ir() && tone.a2_models > api::FIRST_TAKE as u64 && have.is_none() && bresp.hovered() {
        bresp.on_hover_text(format!("Takes {} of the {} captures, spread across the pack; Get all fetches the rest later.", api::FIRST_TAKE, tone.a2_models));
    }
}
