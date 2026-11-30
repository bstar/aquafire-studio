//! The Songs panel: the albums, the songs on each in order, and the stem zips not yet
//! imported. Opened from the song readout in the title bar (Ctrl+O).

use crate::fonts;
use crate::theme::Theme;
use crate::widgets;
use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, RichText, Sense, Vec2};
use aquafire_studio_project::StemZip;
use aquafire_studio_project::albums::{Library, SongInfo};
use std::collections::HashMap;
use std::path::PathBuf;

pub const W: f32 = 640.0;

pub struct State {
    pub open: bool,
    /// The album shown.
    pub album: usize,
    /// Narrows the stem zips.
    pub filter: String,
    /// The stem zips are listed (they are folded away until asked for).
    pub adding: bool,
    /// An album name being typed: for a new album (None) or for the one being renamed.
    pub naming: Option<(Option<usize>, String)>,
    /// The panel's top right corner: under the song readout.
    pub at: Pos2,
    /// The readout that opens it (a click there is not a click outside).
    pub button: Rect,
}

impl Default for State {
    fn default() -> State {
        State { open: false, album: 0, filter: String::new(), adding: false, naming: None, at: Pos2::ZERO, button: Rect::NOTHING }
    }
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub lib: &'a Library,
    pub infos: &'a HashMap<String, SongInfo>,
    pub zips: &'a [Vec<StemZip>],
    /// The open song's folder name.
    pub current: Option<&'a str>,
    /// A song is being opened or imported, or a take recorded: nothing else can be opened.
    pub locked: Option<&'a str>,
    pub stems_dir: String,
}

pub enum Action {
    Open(String),
    Import { path: PathBuf, album: String },
    NewAlbum(String),
    RenameAlbum { album: String, name: String },
    DeleteAlbum(String),
    Move { song: String, album: Option<String>, position: Option<usize> },
}

fn length(s: f64) -> String {
    format!("{}:{:02}", (s / 60.0) as u32, (s % 60.0) as u32)
}

/// A small button with a triangle pointing up or down. True when clicked.
fn arrow(ui: &mut egui::Ui, t: &Theme, up: bool, enabled: bool, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), if enabled { Sense::click() } else { Sense::hover() });
    let resp = if enabled { resp.on_hover_text(tip) } else { resp };
    let face = if resp.is_pointer_button_down_on() { crate::fl::Face::On } else { crate::fl::Face::Up };
    crate::fl::button(ui.painter(), t, rect, crate::fl::R, face, enabled && resp.hovered());
    let (c, d) = (rect.center(), if up { -1.0 } else { 1.0 });
    let pts = vec![Pos2::new(c.x - 5.0, c.y - 3.0 * d), Pos2::new(c.x + 5.0, c.y - 3.0 * d), Pos2::new(c.x, c.y + 4.0 * d)];
    ui.painter().add(egui::Shape::convex_polygon(pts, if enabled { t.text } else { crate::theme::mix(t.panel, t.dim, 0.5) }, egui::Stroke::NONE));
    enabled && resp.clicked()
}

pub fn show(ctx: &egui::Context, st: &mut State, v: &View) -> Vec<Action> {
    let t = v.t;
    let mut out = Vec::new();
    st.album = st.album.min(v.lib.albums.len().saturating_sub(1));
    let screen = ctx.content_rect();
    let x = (st.at.x - W).clamp(8.0, (screen.right() - W - 8.0).max(8.0));
    let max_h = (screen.bottom() - st.at.y - 24.0).max(240.0);
    let area = egui::Area::new(egui::Id::unique("songs_panel")).order(egui::Order::Foreground).fixed_pos(Pos2::new(x, st.at.y)).show(ctx, |ui| {
        ui.set_width(W);
        widgets::card(ui, t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_title(ui, t, "Songs");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::pill_sized(ui, t, "Close (Esc)", false, 26.0).clicked() {
                        st.open = false;
                    }
                    ui.label(RichText::new("Ctrl+PgUp / PgDn: previous / next song").font(fonts::ui(11.0)).color(t.dim));
                });
            });
            ui.add_space(6.0);

            // The albums.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for (i, a) in v.lib.albums.iter().enumerate() {
                    if widgets::menu_item(ui, t, i == st.album, format!("{}  {}", a.name, a.songs.len())).on_hover_text("Show this album's songs").clicked() {
                        st.album = i;
                        st.naming = None;
                    }
                }
                if widgets::pill_sized(ui, t, "+ Album", false, 22.0).on_hover_text("Start a new, empty album").clicked() {
                    st.naming = Some((None, String::new()));
                }
            });
            let Some(album) = v.lib.albums.get(st.album) else { return };

            // A name being typed.
            if let Some((which, name)) = &mut st.naming {
                let which = *which;
                let mut done = None;
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text(if which.is_some() { "The album's name" } else { "The new album's name" }).desired_width(280.0));
                    if !r.has_focus() && !r.lost_focus() {
                        r.request_focus();
                    }
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (widgets::pill_sized(ui, t, if which.is_some() { "Rename" } else { "Add" }, true, 26.0).clicked() || enter) && !name.trim().is_empty() {
                        done = Some(true);
                    }
                    if widgets::pill_sized(ui, t, "Cancel", false, 26.0).clicked() {
                        done = Some(false);
                    }
                });
                if let Some(ok) = done {
                    let (which, name) = st.naming.take().unwrap();
                    if ok {
                        out.push(match which.and_then(|i| v.lib.albums.get(i)) {
                            Some(a) => Action::RenameAlbum { album: a.name.clone(), name },
                            None => {
                                st.album = v.lib.albums.len();
                                Action::NewAlbum(name)
                            }
                        });
                    }
                }
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&album.name).font(fonts::heading(18.0)).color(t.bright));
                ui.label(RichText::new(match album.songs.len() { 0 => "no songs yet".to_string(), 1 => "1 song".to_string(), n => format!("{n} songs") }).font(fonts::ui(12.0)).color(t.dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if album.songs.is_empty() && v.lib.albums.len() > 1 && widgets::pill_sized(ui, t, "Remove", false, 22.0).on_hover_text("Remove this empty album").clicked() {
                        out.push(Action::DeleteAlbum(album.name.clone()));
                    }
                    if widgets::pill_sized(ui, t, "Rename", false, 22.0).clicked() {
                        st.naming = Some((Some(st.album), album.name.clone()));
                    }
                });
            });
            if let Some(why) = v.locked {
                ui.label(RichText::new(why).font(fonts::ui(12.0)).color(t.orange));
            }

            // The songs, in album order.
            let rows_h = (album.songs.len() as f32 * 32.0).min(max_h * 0.5);
            egui::ScrollArea::vertical().id_salt("songs_rows").max_height(rows_h.max(32.0)).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if album.songs.is_empty() {
                    ui.label(RichText::new("Import a stem zip below, or move a song here from another album (right-click a song).").font(fonts::ui(13.0)).color(t.dim));
                }
                for (i, name) in album.songs.iter().enumerate() {
                    let here = v.current == Some(name.as_str());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 52.0, 30.0), Sense::click());
                        let resp = resp.on_hover_text(if here { "The open song" } else { "Open this song" });
                        let p = ui.painter();
                        if here {
                            p.rect_filled(rect, CornerRadius::same(3), crate::theme::mix(t.panel, t.accent, 0.18));
                            p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())), CornerRadius::same(1), t.accent);
                        } else if resp.hovered() {
                            p.rect_filled(rect, CornerRadius::same(3), t.b1);
                        }
                        let y = rect.center().y;
                        p.text(Pos2::new(rect.left() + 30.0, y), Align2::RIGHT_CENTER, format!("{}", i + 1), fonts::mono_medium(12.0), t.dim);
                        p.text(Pos2::new(rect.left() + 42.0, y), Align2::LEFT_CENTER, name, fonts::semi(14.0), if here || resp.hovered() { t.bright } else { t.text });
                        if let Some(info) = v.infos.get(name) {
                            let bpm = if info.bpm.fract().abs() < 0.005 { format!("{:.0} BPM", info.bpm) } else { format!("{:.2} BPM", info.bpm) };
                            p.text(Pos2::new(rect.right() - 170.0, y), Align2::RIGHT_CENTER, bpm, fonts::mono(12.0), t.dim);
                            p.text(Pos2::new(rect.right() - 100.0, y), Align2::RIGHT_CENTER, length(info.length_s), fonts::mono(12.0), t.dim);
                            p.text(Pos2::new(rect.right() - 10.0, y), Align2::RIGHT_CENTER, format!("{} tracks", info.tracks), fonts::mono(12.0), t.dim);
                        }
                        if resp.clicked() && !here && v.locked.is_none() {
                            out.push(Action::Open(name.clone()));
                        }
                        resp.context_menu(|ui| {
                            if i > 0 && ui.button("Move to the top").clicked() {
                                out.push(Action::Move { song: name.clone(), album: None, position: Some(1) });
                                ui.close();
                            }
                            for (j, other) in v.lib.albums.iter().enumerate() {
                                if j != st.album && ui.button(format!("Move to {}", other.name)).clicked() {
                                    out.push(Action::Move { song: name.clone(), album: Some(other.name.clone()), position: None });
                                    ui.close();
                                }
                            }
                        });
                        if arrow(ui, t, true, i > 0, "Earlier on the album") {
                            out.push(Action::Move { song: name.clone(), album: None, position: Some(i) });
                        }
                        if arrow(ui, t, false, i + 1 < album.songs.len(), "Later on the album") {
                            out.push(Action::Move { song: name.clone(), album: None, position: Some(i + 2) });
                        }
                    });
                }
            });

            // Stem zips that are not songs yet.
            ui.add_space(8.0);
            let fresh: Vec<&StemZip> = v.zips.iter().filter_map(|g| g.first()).filter(|z| v.lib.place(&z.title).is_none()).collect();
            let low = st.filter.trim().to_lowercase();
            // Folded away until asked for (an album with no songs yet shows them).
            let adding = st.adding || album.songs.is_empty();
            let head = ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 24.0), Sense::hover());
                let c = r.center();
                let pts = if adding {
                    vec![Pos2::new(c.x - 5.0, c.y - 3.0), Pos2::new(c.x + 5.0, c.y - 3.0), Pos2::new(c.x, c.y + 4.0)]
                } else {
                    vec![Pos2::new(c.x - 3.0, c.y - 5.0), Pos2::new(c.x + 4.0, c.y), Pos2::new(c.x - 3.0, c.y + 5.0)]
                };
                ui.painter().add(egui::Shape::convex_polygon(pts, t.dim, egui::Stroke::NONE));
                widgets::card_title(ui, t, &format!("Add a song to {}", album.name));
                ui.label(RichText::new(format!("{} stem zips not imported yet", fresh.len())).font(fonts::ui(12.0)).color(t.dim));
                if adding {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::TextEdit::singleline(&mut st.filter).hint_text("Find a song").desired_width(180.0)).rect.left()
                    }).inner
                } else {
                    f32::INFINITY
                }
            });
            // The whole heading opens and closes the list, but for the Find field.
            if !album.songs.is_empty() {
                let mut r = head.response.rect;
                r.max.x = r.max.x.min(head.inner - 8.0);
                let resp = ui.interact(r, ui.scope_id().with("songs_adding"), Sense::click()).on_hover_text(if adding { "Hide the stem zips".to_string() } else { format!("Show the stem zips in {}", v.stems_dir) });
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    st.adding = !adding;
                }
            }
            if !adding {
                return;
            }
            ui.add_space(2.0);
            egui::ScrollArea::vertical().id_salt("songs_zips").max_height((max_h - rows_h - 220.0).max(120.0)).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let mut any = false;
                for z in fresh.iter().filter(|z| low.is_empty() || z.title.to_lowercase().contains(&low)) {
                    any = true;
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let row = ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 84.0, 28.0), Sense::hover());
                        let p = ui.painter();
                        p.text(Pos2::new(rect.left() + 42.0, rect.center().y), Align2::LEFT_CENTER, &z.title, fonts::ui(14.0), t.text);
                        p.text(Pos2::new(rect.right() - 10.0, rect.center().y), Align2::RIGHT_CENTER, z.bpm.map(|b| format!("{b:.0} BPM")).unwrap_or_else(|| "no tempo in the name".into()), fonts::mono(12.0), t.dim);
                        if v.locked.is_none() && widgets::pill_sized(ui, t, "Import", false, 24.0).on_hover_text(format!("Copy the stems into a new song on {} and open it", album.name)).clicked() {
                            out.push(Action::Import { path: z.path.clone(), album: album.name.clone() });
                        }
                    });
                    // A faint wash under the row the pointer is on.
                    if ui.rect_contains_pointer(row.response.rect) {
                        ui.painter().set(bg, egui::Shape::rect_filled(row.response.rect, CornerRadius::same(3), crate::theme::mix(t.panel, t.b1, 0.6)));
                    }
                }
                if !any {
                    ui.label(RichText::new(if fresh.is_empty() { "Every stem zip is already a song." } else { "No stem zip matches." }).font(fonts::ui(13.0)).color(t.dim));
                }
            });
        });
    });
    // Esc, or a click outside the panel and its button, closes it.
    let rect = area.response.rect;
    let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p) && !st.button.contains(p)));
    let menu_open = egui::Popup::is_any_open(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && st.naming.is_none() || (outside && !menu_open) {
        st.open = false;
    }
    if !st.open {
        st.naming = None;
    }
    out
}
