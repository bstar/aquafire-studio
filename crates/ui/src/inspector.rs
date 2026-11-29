//! The inspector column: the cards for the current mode (BASELINE.md › Inspector).
//! M1 builds Arrange (Import, Sync to the click, STAR/FIRE noticed, Recent changes).

use crate::fonts;
use crate::lanes::track_color;
use crate::theme::Theme;
use crate::widgets::{
    self, badge, card, card_title, pill, pill_accent, pill_later, pill_small, well,
};
use eframe::egui::{self, Align2, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use starfire_engine::{Command, Who};
use starfire_model::{Section, Snap, Song};
use starfire_project::StemZip;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub enum Action {
    Exec(Command),
    Undo,
    ToggleImportList,
    Ask(String),
    PlayBar1,
}

pub struct Ctx<'a> {
    pub t: &'a Theme,
    pub song: Option<&'a Song>,
    pub song_dir: Option<&'a std::path::Path>,
    pub zips: &'a [Vec<StemZip>],
    pub album_songs: &'a [PathBuf],
    pub show_import_list: bool,
    pub notes: &'a [String],
    pub history: &'a [(Who, String)],
    pub peaks: &'a HashMap<u32, Arc<Vec<f32>>>,
    pub busy: Option<&'a str>,
}

pub fn arrange(ui: &mut Ui, c: &Ctx) -> Vec<Action> {
    let mut out = Vec::new();
    ui.spacing_mut().item_spacing.y = 8.0;
    import_card(ui, c, &mut out);
    if let Some(song) = c.song {
        sync_card(ui, c, song, &mut out);
    }
    noticed_card(ui, c, &mut out);
    changes_card(ui, c, &mut out);
    out
}

pub fn later(ui: &mut Ui, t: &Theme, mode: &str, milestone: &str, what: &str) {
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            card_title(ui, t, mode);
            badge(ui, milestone, t.raised, t.dim);
        });
        ui.label(RichText::new(what).font(fonts::ui(13.0)).color(t.dim));
    });
}

fn import_card(ui: &mut Ui, c: &Ctx, out: &mut Vec<Action>) {
    let t = c.t;
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Import", c.song.is_none());
            if c.song.is_some() && !c.show_import_list {
                badge(ui, "DONE", t.ok, t.ink);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if c.show_import_list {
                    "Close"
                } else if c.song.is_some() {
                    "Import another song"
                } else {
                    "Choose a song"
                };
                if pill(ui, t, label).clicked() {
                    out.push(Action::ToggleImportList);
                }
            });
        });
        if crate::widgets::folded(ui) {
            return;
        }
        if c.show_import_list || c.song.is_none() {
            zip_list(ui, c, out);
            return;
        }
        let song = c.song.unwrap();
        if let Some(src) = &song.imported_from {
            well(ui, t, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("");
                ui.label(
                    RichText::new(format!("✓  {name}"))
                        .font(fonts::semi(13.0))
                        .color(t.bright),
                );
                ui.label(
                    RichText::new(if starfire_model::bpm_from_name(name).is_some() {
                        "      used · BPM read from the file name"
                    } else {
                        "      used · no BPM in the name, set the tempo by hand"
                    })
                    .font(fonts::ui(12.0))
                    .color(t.dim),
                );
                // The other zip(s) for the same song, if any, were skipped.
                if let Some(group) = c.zips.iter().find(|g| g.iter().any(|z| &z.path == src)) {
                    for z in group.iter().filter(|z| &z.path != src) {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "×  {}",
                                z.path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                            ))
                            .font(fonts::ui(13.0))
                            .color(t.dim),
                        );
                        ui.label(
                            RichText::new("      skipped · same song, BPM-named zip preferred")
                                .font(fonts::ui(12.0))
                                .color(t.dim),
                        );
                    }
                }
            });
        }
        egui::Grid::new("stems")
            .num_columns(2)
            .spacing(Vec2::new(28.0, 6.0))
            .show(ui, |ui| {
                for (i, tr) in song.tracks.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(5.0, 18.0), Sense::hover());
                        ui.painter()
                            .rect_filled(r, CornerRadius::same(3), track_color(t, tr));
                        ui.label(
                            RichText::new(&tr.name)
                                .font(fonts::ui(13.0))
                                .color(t.bright),
                        );
                        let secs = c
                            .peaks
                            .get(&tr.id)
                            .map(|p| p.len() as f64 / crate::lanes::PEAKS_PER_SEC as f64)
                            .unwrap_or(song.length_s);
                        ui.label(
                            RichText::new(format!("{}:{:04.1}", (secs / 60.0) as u32, secs % 60.0))
                                .font(fonts::mono_medium(11.0))
                                .color(t.dim),
                        );
                    });
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        if let Some(dir) = c.song_dir {
            ui.label(
                RichText::new(format!(
                    "{} kHz · copied to {}",
                    song.sample_rate / 1000,
                    dir.display()
                ))
                .font(fonts::ui(12.0))
                .color(t.dim),
            );
        }
    });
}

fn zip_list(ui: &mut Ui, c: &Ctx, out: &mut Vec<Action>) {
    let t = c.t;
    if !c.album_songs.is_empty() {
        ui.label(
            RichText::new("In the album")
                .font(fonts::semi(12.0))
                .color(t.dim),
        );
        for p in c.album_songs {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(p.file_name().and_then(|n| n.to_str()).unwrap_or(""))
                        .font(fonts::ui(13.0))
                        .color(t.bright),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_small(ui, t, "Open").clicked() {
                        out.push(Action::Exec(Command::OpenSong { path: p.clone() }));
                    }
                });
            });
        }
        ui.add_space(4.0);
    }
    ui.label(
        RichText::new(format!(
            "Stem zips · {}",
            starfire_project::default_stems_dir().display()
        ))
        .font(fonts::semi(12.0))
        .color(t.dim),
    );
    egui::ScrollArea::vertical()
        .max_height(520.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for group in c.zips {
                let z = &group[0];
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&z.title)
                            .font(fonts::ui(13.0))
                            .color(t.bright),
                    );
                    ui.label(
                        RichText::new(
                            z.bpm
                                .map(|b| format!("{b} BPM"))
                                .unwrap_or_else(|| "no BPM".into()),
                        )
                        .font(fonts::mono_medium(11.0))
                        .color(t.dim),
                    );
                    if group.len() > 1 {
                        ui.label(
                            RichText::new(format!("+{} other", group.len() - 1))
                                .font(fonts::ui(11.0))
                                .color(t.dim),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if c.busy.is_none() && pill_small(ui, t, "Import").clicked() {
                            out.push(Action::Exec(Command::ImportZip {
                                album: None,
                                path: z.path.clone(),
                            }));
                        }
                    });
                });
            }
        });
}

fn sync_card(ui: &mut Ui, c: &Ctx, s: &Song, out: &mut Vec<Action>) {
    let t = c.t;
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Sync to the click", false);
            match &s.sync {
                Some(r) if r.on_the_grid => badge(ui, "ON THE GRID", t.ok, t.ink),
                Some(_) => badge(ui, "DRIFTS", t.rec, t.ink),
                None => badge(ui, "NOT MEASURED", t.raised, t.dim),
            }
        });
        if crate::widgets::folded(ui) {
            return;
        }
        let r = s.sync.as_ref();
        let stats = [
            (
                "Tempo",
                format!("{:.2}", s.bpm),
                r.map(|r| format!("measured {:.4}", r.measured_bpm))
                    .unwrap_or_else(|| "set by hand".into()),
            ),
            (
                "Bar 1 starts at",
                format!("{:.3} s", s.bar1_offset_s),
                "first downbeat of the drum grid".into(),
            ),
            (
                "Hits on the grid",
                r.map(|r| format!("{:.0}%", r.on_grid * 100.0))
                    .unwrap_or_else(|| "—".into()),
                r.map(|r| format!("within 30 ms · {} drum hits", r.hits))
                    .unwrap_or_default(),
            ),
            (
                "Drift",
                r.map(|r| format!("{:+.1} ms/min", r.drift_ms_per_min))
                    .unwrap_or_else(|| "—".into()),
                r.map(|r| {
                    format!(
                        "about {:.0} ms over the song",
                        (r.drift_ms_per_min as f64 * s.length_s / 60.0).abs()
                    )
                })
                .unwrap_or_default(),
            ),
        ];
        egui::Grid::new("sync-stats")
            .num_columns(2)
            .spacing(Vec2::new(10.0, 10.0))
            .min_col_width((ui.available_width() - 10.0) / 2.0)
            .show(ui, |ui| {
                for (i, (label, value, sub)) in stats.iter().enumerate() {
                    ui.vertical(|ui| {
                        well(ui, t, |ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.label(RichText::new(*label).font(fonts::ui(12.0)).color(t.dim));
                            ui.label(RichText::new(value).font(fonts::mono(24.0)).color(t.bright));
                            ui.label(RichText::new(sub).font(fonts::ui(11.0)).color(t.dim));
                        });
                    });
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        if let Some(r) = r {
            well(ui, t, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Drum hits vs the grid, every 20 s")
                            .font(fonts::ui(12.0))
                            .color(t.dim),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new("±5 ms")
                                .font(fonts::mono_medium(11.0))
                                .color(t.dim),
                        );
                    });
                });
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 110.0), Sense::hover());
                let p = ui.painter_at(rect);
                let mid = rect.center().y;
                p.line_segment(
                    [Pos2::new(rect.left(), mid), Pos2::new(rect.right(), mid)],
                    Stroke::new(1.0, t.line),
                );
                for y in [rect.top() + 5.0, rect.bottom() - 5.0] {
                    p.line_segment(
                        [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                        Stroke::new(1.0, t.line.gamma_multiply(0.6)),
                    );
                }
                let n = r.windows_ms.len().max(1);
                let bw = (rect.width() / n as f32 * 0.66).min(18.0);
                for (i, v) in r.windows_ms.iter().enumerate() {
                    let x = rect.left() + (i as f32 + 0.5) * rect.width() / n as f32;
                    let h = (v.abs() / 5.0 * 50.0).clamp(2.0, 50.0);
                    let rr = if *v >= 0.0 {
                        Rect::from_min_max(
                            Pos2::new(x - bw / 2.0, mid - h),
                            Pos2::new(x + bw / 2.0, mid),
                        )
                    } else {
                        Rect::from_min_max(
                            Pos2::new(x - bw / 2.0, mid),
                            Pos2::new(x + bw / 2.0, mid + h),
                        )
                    };
                    p.rect_filled(
                        rr,
                        CornerRadius::same(3),
                        if v.abs() <= 5.0 { t.ok } else { t.rec },
                    );
                }
                ui.horizontal(|ui| {
                    let end = s.length_s;
                    ui.label(
                        RichText::new("0:00")
                            .font(fonts::mono_medium(10.0))
                            .color(t.dim),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{}:{:02}",
                                (end / 60.0) as u32,
                                (end % 60.0) as u32
                            ))
                            .font(fonts::mono_medium(10.0))
                            .color(t.dim),
                        );
                    });
                });
            });
        }
        ui.label(
            RichText::new("How to keep the stems on the grid")
                .font(fonts::ui(12.0))
                .color(t.dim),
        );
        egui::Frame::new()
            .fill(t.inp)
            .stroke(Stroke::new(1.0, t.line))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                let fixes = [
                    ("Fixed tempo", "one BPM and a start offset", true, true),
                    (
                        "Tempo map follows the audio",
                        "for songs that wander · coming later",
                        false,
                        false,
                    ),
                    (
                        "Warp the audio to the grid",
                        "time-stretch onto a fixed BPM · coming later",
                        false,
                        false,
                    ),
                ];
                for (name, sub, on, enabled) in fixes {
                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 50.0), Sense::hover());
                    let p = ui.painter_at(rect);
                    if on {
                        p.rect_filled(rect, CornerRadius::same(3), t.accent);
                    }
                    let (fg, fg2) = if on {
                        (t.ink, t.ink)
                    } else if enabled {
                        (t.text, t.dim)
                    } else {
                        (t.dim, t.dim)
                    };
                    p.text(
                        Pos2::new(rect.left() + 14.0, rect.top() + 16.0),
                        Align2::LEFT_CENTER,
                        format!("{name}{}", if on { " · chosen" } else { "" }),
                        fonts::semi(14.0),
                        fg,
                    );
                    p.text(
                        Pos2::new(rect.left() + 14.0, rect.top() + 35.0),
                        Align2::LEFT_CENTER,
                        sub,
                        fonts::ui(12.0),
                        fg2,
                    );
                }
            });
        ui.horizontal_wrapped(|ui| {
            for (label, ms) in [
                ("Bar 1 −10 ms", -10.0),
                ("−1 ms", -1.0),
                ("+1 ms", 1.0),
                ("+10 ms", 10.0),
            ] {
                if pill(ui, t, label).clicked() {
                    out.push(Action::Exec(Command::NudgeBar1 { ms }));
                }
            }
            if pill_accent(ui, t, "Play bar 1 with click").clicked() {
                out.push(Action::PlayBar1);
            }
            if c.busy.is_none() && pill(ui, t, "Re-analyse").clicked() {
                out.push(Action::Exec(Command::AnalyzeSync));
            }
        });
    });
}

fn noticed_card(ui: &mut Ui, c: &Ctx, out: &mut Vec<Action>) {
    let t = c.t;
    card(ui, t, |ui| {
        crate::widgets::card_fold(ui, t, "Noticed", true);
        if crate::widgets::folded(ui) {
            return;
        }
        if c.notes.is_empty() {
            ui.label(
                RichText::new("Nothing yet. Import a song and STAR/FIRE will check its timing.")
                    .font(fonts::ui(13.0))
                    .color(t.dim),
            );
        }
        for n in c.notes {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(6.0, 18.0), Sense::hover());
                ui.painter()
                    .circle_filled(Pos2::new(r.center().x, r.top() + 9.0), 3.0, t.accent);
                ui.add(
                    egui::Label::new(RichText::new(n).font(fonts::ui(13.0)).color(t.text)).wrap(),
                );
            });
        }
        ui.horizontal_wrapped(|ui| {
            if c.song.is_some() && c.busy.is_none() && pill_accent(ui, t, "Name the sections").clicked() {
                out.push(Action::Ask("Name the sections properly (Intro, Verse, Chorus, Solo, Bridge, Outro …) from the activity, merging or splitting where the music says so.".into()));
            }
            pill_later(ui, t, "Go to Practice");
        });
    });
}

fn changes_card(ui: &mut Ui, c: &Ctx, out: &mut Vec<Action>) {
    let t = c.t;
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Recent changes", false);
            ui.label(
                RichText::new("yours and the assistant's")
                    .font(fonts::ui(12.0))
                    .color(t.dim),
            );
        });
        if crate::widgets::folded(ui) {
            return;
        }
        if c.history.is_empty() {
            ui.label(
                RichText::new("No changes yet.")
                    .font(fonts::ui(13.0))
                    .color(t.dim),
            );
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(ui.available_height().max(120.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for (i, (who, label)) in c.history.iter().rev().enumerate() {
                    egui::Frame::new()
                        .fill(t.inp)
                        .corner_radius(CornerRadius::same(3))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (txt, col) = match who {
                                    Who::You => ("You", t.dim),
                                    Who::Ai => ("AI", t.accent),
                                };
                                ui.add_sized(
                                    Vec2::new(40.0, 18.0),
                                    egui::Label::new(
                                        RichText::new(txt).font(fonts::semi(11.0)).color(col),
                                    ),
                                );
                                ui.label(RichText::new(label).font(fonts::ui(13.0)).color(t.text));
                                if i == 0 && c.busy.is_none() {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if widgets::pill_small(ui, t, "Undo").clicked() {
                                                out.push(Action::Undo);
                                            }
                                        },
                                    );
                                }
                            });
                        });
                }
            });
    });
}

/// What the Clip card asks for.
pub enum ClipAction {
    Op(crate::ClipOp),
    AllTracks(bool),
    Clear,
}

/// The selected clip or range: buttons for every edit, the hotkeys beside them.
pub fn clip_card(
    ui: &mut Ui,
    t: &Theme,
    s: &Song,
    sel: crate::lanes::Selection,
    all_tracks: bool,
) -> Vec<ClipAction> {
    use crate::ClipOp;
    use starfire_engine::fmt_bar;
    use starfire_model::clip_edit;
    let mut out = Vec::new();
    let Some(tr) = s.track(sel.track) else {
        out.push(ClipAction::Clear);
        return out;
    };
    let bars =
        |a: f64, b: f64| format!("bars {}–{}", fmt_bar(s.s_to_bar(a)), fmt_bar(s.s_to_bar(b)));
    let dur = |sec: f64| {
        if sec < 60.0 {
            format!("{sec:.1} s")
        } else {
            format!("{}:{:04.1}", (sec / 60.0) as u32, sec % 60.0)
        }
    };
    card(ui, t, |ui| {
        if sel.is_range() {
            ui.horizontal(|ui| {
                crate::widgets::card_fold(ui, t, "Range", true);
                let (r, _) = ui.allocate_exact_size(Vec2::new(5.0, 18.0), Sense::hover());
                ui.painter()
                    .rect_filled(r, CornerRadius::same(3), track_color(t, tr));
                ui.label(
                    RichText::new(if all_tracks {
                        "All tracks"
                    } else {
                        tr.name.as_str()
                    })
                    .font(fonts::semi(13.0))
                    .color(t.bright),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_small(ui, t, "Clear").clicked() {
                        out.push(ClipAction::Clear);
                    }
                });
            });
            if crate::widgets::folded(ui) {
                return;
            }
            ui.label(
                RichText::new(format!(
                    "{} · {}",
                    bars(sel.a_s, sel.b_s),
                    dur(sel.b_s - sel.a_s)
                ))
                .font(fonts::mono_medium(12.0))
                .color(t.dim),
            );
            let mut all = all_tracks;
            if ui
                .checkbox(
                    &mut all,
                    RichText::new("Apply to all tracks")
                        .font(fonts::ui(13.0))
                        .color(t.text),
                )
                .changed()
            {
                out.push(ClipAction::AllTracks(all));
            }
            let track = if all_tracks {
                "all".to_string()
            } else {
                tr.name.clone()
            };
            let (a, b) = (s.s_to_bar(sel.a_s), s.s_to_bar(sel.b_s));
            ui.horizontal_wrapped(|ui| {
                if pill_accent(ui, t, "Cut out").on_hover_text("Remove this audio, leaving silence (Delete)").clicked() {
                    out.push(ClipAction::Op(ClipOp::Remove));
                }
                if pill(ui, t, "Mute").on_hover_text("Silence it but keep the clip (M)").clicked() {
                    out.push(ClipAction::Op(ClipOp::Exec(Command::MuteRegion { track: track.clone(), start_bar: a.into(), end_bar: b.into(), on: true })));
                }
                if pill(ui, t, "Unmute").clicked() {
                    out.push(ClipAction::Op(ClipOp::Exec(Command::MuteRegion { track: track.clone(), start_bar: a.into(), end_bar: b.into(), on: false })));
                }
                let fade = |direction| Command::Fade { track: track.clone(), direction, from: a.into(), to: b.into(), silent_until: None, silent_from: None };
                if pill(ui, t, "Fade out").on_hover_text("Full level at the start of the selection, silent at its end; the rest of the section is clipped out").clicked() {
                    out.push(ClipAction::Op(ClipOp::Exec(fade(starfire_engine::FadeDir::Out))));
                }
                if pill(ui, t, "Fade in").on_hover_text("Clipped out from the section start, silent at the start of the selection, full level at its end").clicked() {
                    out.push(ClipAction::Op(ClipOp::Exec(fade(starfire_engine::FadeDir::In))));
                }
                if pill(ui, t, "Split at edges").clicked() {
                    out.push(ClipAction::Op(ClipOp::Exec(Command::SplitClip { track: track.clone(), bar: a.into() })));
                    out.push(ClipAction::Op(ClipOp::Exec(Command::SplitClip { track: track.clone(), bar: b.into() })));
                }
            });
        } else {
            let Some(ci) = clip_edit::at(tr.clips(), sel.a_s, 0.0) else {
                out.push(ClipAction::Clear);
                return;
            };
            let c = &tr.clips()[ci];
            let at = s.s_to_bar(c.start_s + c.len_s / 2.0);
            let track = tr.name.clone();
            ui.horizontal(|ui| {
                crate::widgets::card_fold(ui, t, "Clip", true);
                let (r, _) = ui.allocate_exact_size(Vec2::new(5.0, 18.0), Sense::hover());
                ui.painter()
                    .rect_filled(r, CornerRadius::same(3), track_color(t, tr));
                ui.label(
                    RichText::new(&tr.name)
                        .font(fonts::semi(13.0))
                        .color(t.bright),
                );
                if c.mute {
                    badge(ui, "MUTED", t.raised, t.dim);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_small(ui, t, "Clear").clicked() {
                        out.push(ClipAction::Clear);
                    }
                });
            });
            if crate::widgets::folded(ui) {
                return;
            }
            ui.label(
                RichText::new(format!(
                    "{} · {} · clip {} of {}",
                    bars(c.start_s, c.end_s()),
                    dur(c.len_s),
                    ci + 1,
                    tr.clips().len()
                ))
                .font(fonts::mono_medium(12.0))
                .color(t.dim),
            );
            ui.horizontal_wrapped(|ui| {
                if pill_accent(ui, t, "Split at playhead")
                    .on_hover_text("Ctrl+T")
                    .clicked()
                {
                    out.push(ClipAction::Op(ClipOp::SplitAtPlayhead));
                }
                if pill(ui, t, if c.mute { "Unmute" } else { "Mute" })
                    .on_hover_text("M")
                    .clicked()
                {
                    out.push(ClipAction::Op(ClipOp::ToggleMute));
                }
                if pill(ui, t, "Delete").on_hover_text("Delete").clicked() {
                    out.push(ClipAction::Op(ClipOp::Remove));
                }
                if pill(ui, t, "Restore whole track")
                    .on_hover_text("Throw away every edit on this track")
                    .clicked()
                {
                    out.push(ClipAction::Op(ClipOp::Exec(Command::RestoreTrack {
                        track: track.clone(),
                    })));
                }
            });
            let presets: [(&str, f64); 5] = [
                ("Off", 0.0),
                ("10 ms", 10.0),
                ("50 ms", 50.0),
                ("200 ms", 200.0),
                ("1 s", 1000.0),
            ];
            for (label, now, is_in) in [
                ("Fade in", c.fade_in_s, true),
                ("Fade out", c.fade_out_s, false),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(
                        Vec2::new(70.0, 28.0),
                        egui::Label::new(RichText::new(label).font(fonts::ui(13.0)).color(t.dim)),
                    );
                    for (name, ms) in presets {
                        let on = ((now * 1000.0) - ms).abs() < 0.5;
                        let r = if on {
                            widgets::pill_sized(ui, t, name, true, 28.0)
                        } else {
                            pill_small(ui, t, name)
                        };
                        if r.clicked() && !on {
                            let (fi, fo) = if is_in {
                                (Some(ms), None)
                            } else {
                                (None, Some(ms))
                            };
                            out.push(ClipAction::Op(ClipOp::Exec(Command::SetFades {
                                track: track.clone(),
                                at_bar: at.into(),
                                fade_in_ms: fi,
                                fade_out_ms: fo,
                            })));
                        }
                    }
                    let custom = presets
                        .iter()
                        .all(|(_, ms)| ((now * 1000.0) - ms).abs() >= 0.5);
                    if custom {
                        ui.label(
                            RichText::new(format!("{:.0} ms", now * 1000.0))
                                .font(fonts::mono_medium(12.0))
                                .color(t.bright),
                        );
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.add_sized(
                    Vec2::new(70.0, 28.0),
                    egui::Label::new(RichText::new("Gain").font(fonts::ui(13.0)).color(t.dim)),
                );
                for (name, d) in [
                    ("−6", -6.0f32),
                    ("−3", -3.0),
                    ("−1", -1.0),
                    ("+1", 1.0),
                    ("+3", 3.0),
                ] {
                    if pill_small(ui, t, name).clicked() {
                        out.push(ClipAction::Op(ClipOp::Exec(Command::SetClipGain {
                            track: track.clone(),
                            at_bar: at.into(),
                            db: c.gain_db + d,
                        })));
                    }
                }
                let r = if c.gain_db == 0.0 {
                    widgets::pill_sized(ui, t, "0 dB", true, 28.0)
                } else {
                    pill_small(ui, t, "0 dB")
                };
                if r.clicked() && c.gain_db != 0.0 {
                    out.push(ClipAction::Op(ClipOp::Exec(Command::SetClipGain {
                        track: track.clone(),
                        at_bar: at.into(),
                        db: 0.0,
                    })));
                }
                ui.label(
                    RichText::new(format!("{:+.1} dB", c.gain_db))
                        .font(fonts::mono_medium(12.0))
                        .color(t.bright),
                );
            });
        }
        ui.label(
            RichText::new("Drag in a lane to select a range · drag a clip's top or bottom edge to trim it (snaps to beats, Shift for free) · Ctrl+T split · Delete · M mute · Esc deselect")
                .font(fonts::ui(12.0))
                .color(t.dim),
        );
    });
    out
}

/// The section under the playhead: rename it, or slice it in two at the bar line nearest the
/// playhead and name the new part.
pub fn section_card(ui: &mut Ui, t: &Theme, s: &Song, play_s: f64, snap: Snap) -> Vec<Command> {
    let mut out = Vec::new();
    let play_bar = s.s_to_bar(play_s);
    let Some((k, sec)) = s
        .sections
        .iter()
        .enumerate()
        .find(|(_, x)| play_bar >= x.start_bar && play_bar < x.end_bar)
    else {
        return out;
    };
    let field = |ui: &mut Ui, buf: &mut String, hint: &str| {
        ui.add(
            egui::TextEdit::singleline(buf)
                .hint_text(RichText::new(hint).color(t.dim))
                .font(fonts::ui(13.0))
                .text_color(t.text)
                .margin(egui::Margin::symmetric(10, 6))
                .desired_width(ui.available_width() - 90.0),
        )
    };
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Section", true);
            let (r, _) = ui.allocate_exact_size(Vec2::new(5.0, 18.0), Sense::hover());
            ui.painter()
                .rect_filled(r, CornerRadius::same(3), crate::lanes::section_color(t, &sec.name, k));
            ui.label(RichText::new(&sec.name).font(fonts::semi(13.0)).color(t.bright));
            ui.label(
                RichText::new(sec.span(s.beats_per_bar))
                    .font(fonts::mono_medium(12.0))
                    .color(t.dim),
            );
        });
        if crate::widgets::folded(ui) {
            return;
        }
        // Rename. The buffer follows the section under the playhead.
        let rename_id = ui.make_persistent_id("section_rename");
        let mut rename: (String, String) = ui
            .data(|d| d.get_temp(rename_id))
            .filter(|(of, _): &(String, String)| of == &sec.name)
            .unwrap_or_else(|| (sec.name.clone(), sec.name.clone()));
        ui.horizontal(|ui| {
            let r = field(ui, &mut rename.1, "Section name");
            let changed = !rename.1.trim().is_empty() && rename.1.trim() != sec.name;
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if changed && (pill(ui, t, "Rename").clicked() || enter) {
                out.push(Command::RenameSection { from: sec.name.clone(), to: rename.1.trim().to_string() });
            } else if !changed {
                pill_later(ui, t, "Rename");
            }
        });
        ui.data_mut(|d| d.insert_temp(rename_id, rename));
        // Split at the snap line nearest the playhead.
        let bpb = s.beats_per_bar;
        let at = snap.apply(play_bar, bpb);
        if at > sec.start_bar + 1e-6 && at < sec.end_bar - 1e-6 {
            let first = Section { end_bar: at, ..sec.clone() };
            let second = Section { start_bar: at, ..sec.clone() };
            let split_id = ui.make_persistent_id("section_split_name");
            let mut name: String = ui.data(|d| d.get_temp(split_id)).unwrap_or_default();
            ui.label(
                RichText::new(format!(
                    "Split at {}: {} keeps {}, the new section gets {}",
                    starfire_model::fmt_position(at, bpb),
                    sec.name,
                    first.span(bpb),
                    second.span(bpb)
                ))
                .font(fonts::ui(12.0))
                .color(t.dim),
            );
            ui.horizontal(|ui| {
                let r = field(ui, &mut name, "New section's name");
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !name.trim().is_empty() {
                    if pill_accent(ui, t, "Split").clicked() || enter {
                        out.push(Command::SplitSection { at_bar: at.into(), name: name.trim().to_string(), snap });
                        name.clear();
                    }
                } else {
                    pill_later(ui, t, "Split");
                }
            });
            ui.data_mut(|d| d.insert_temp(split_id, name));
        } else {
            ui.label(
                RichText::new("To split it, put the playhead inside the section, away from its edges (click or drag it there).")
                    .font(fonts::ui(12.0))
                    .color(t.dim),
            );
        }
    });
    out
}

pub struct PracticeView<'a> {
    pub song: &'a Song,
    pub play_s: f64,
    pub loop_bars: Option<(f64, f64)>,
    pub comparing: bool,
    /// Beats of count-in still to come, while counting in.
    pub counting_in: Option<u32>,
}

/// The Practice card (BASELINE.md › Inspector › Practice): loop, count-in, the part you are
/// learning, its level and A/B, and the speed.
pub fn practice_card(ui: &mut Ui, t: &Theme, v: &PracticeView) -> Vec<Command> {
    let mut out = Vec::new();
    let s = v.song;
    let p = &s.practice;
    let bpb = s.beats_per_bar;
    let label = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).font(fonts::semi(12.0)).color(t.dim).extra_letter_spacing(0.6));
    };
    let note = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).font(fonts::ui(12.0)).color(t.dim));
    };
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Practice", true);
            if let Some(n) = v.counting_in {
                badge(ui, &format!("COUNT-IN {n}"), t.accent, t.ink);
            } else if v.comparing {
                badge(ui, "HEARING THE PART", t.orange, t.ink);
            }
        });
        if crate::widgets::folded(ui) {
            return;
        }

        // Loop: the section under the playhead, or what is looped now.
        label(ui, "LOOP");
        let play_bar = s.s_to_bar(v.play_s);
        let here = s.sections.iter().enumerate().find(|(_, x)| play_bar >= x.start_bar && play_bar < x.end_bar);
        ui.horizontal(|ui| {
            let looped = v.loop_bars.map(|(a, b)| {
                let named = s.sections.iter().find(|x| starfire_model::same_line(x.start_bar, a) && starfire_model::same_line(x.end_bar, b));
                let span = Section { name: String::new(), start_bar: a, end_bar: b, note: String::new() }.span(bpb);
                match named {
                    Some(x) => format!("{} · {span}", x.name),
                    None => span,
                }
            });
            ui.label(RichText::new(looped.as_deref().unwrap_or("Off")).font(fonts::semi(13.0)).color(if looped.is_some() { t.bright } else { t.dim }));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if v.loop_bars.is_some() && pill_small(ui, t, "Clear (L)").clicked() {
                    out.push(Command::ClearLoop);
                }
                if let Some((k, sec)) = here {
                    let already = v.loop_bars.is_some_and(|(a, b)| starfire_model::same_line(a, sec.start_bar) && starfire_model::same_line(b, sec.end_bar));
                    if !already {
                        let r = pill_small(ui, t, &format!("Loop {}", sec.name));
                        let dot = Rect::from_center_size(Pos2::new(r.rect.left() + 9.0, r.rect.center().y), Vec2::new(4.0, 12.0));
                        ui.painter().rect_filled(dot, CornerRadius::same(2), crate::lanes::section_color(t, &sec.name, k));
                        if r.clicked() {
                            out.push(Command::LoopSection { name: sec.name.clone(), to: None });
                        }
                    }
                }
            });
        });

        // Count-in.
        label(ui, "COUNT-IN");
        ui.horizontal(|ui| {
            let sel = p.count_in_bars.min(4) as usize;
            if let Some(i) = widgets::segmented(ui, t, &["Off", "1", "2", "3", "4 bars"], sel, 28.0, false) {
                out.push(Command::SetCountIn { bars: i as u32, each_pass: None });
            }
            if p.count_in_bars > 0
                && let Some(i) = widgets::segmented(ui, t, &["First pass", "Every pass"], p.count_in_each_pass as usize, 28.0, false)
            {
                out.push(Command::SetCountIn { bars: p.count_in_bars, each_pass: Some(i == 1) });
            }
        });

        // A moment to get ready before the loop comes round again.
        label(ui, "BETWEEN PASSES");
        ui.horizontal(|ui| {
            const GAPS: [f64; 4] = [0.0, 1.0, 2.0, 4.0];
            let sel = GAPS.iter().position(|g| *g == p.loop_gap_beats).unwrap_or(GAPS.len());
            if let Some(i) = widgets::segmented(ui, t, &["No gap", "1 beat", "2 beats", "4 beats"], sel, 28.0, false) {
                out.push(Command::SetLoopGap { beats: GAPS[i] });
            }
        })
        .response
        .on_hover_text("Beats of click after each pass of the loop, before it starts again.\nA count-in before every pass takes its place.");

        // The part being learnt.
        label(ui, "YOUR PART");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            let none = p.part.is_none();
            if chip(ui, t, "None", none, t.dim).clicked() && !none {
                out.push(Command::SetPracticePart { track: "none".into() });
            }
            for tr in &s.tracks {
                let on = p.part == Some(tr.id);
                if chip(ui, t, &tr.name, on, track_color(t, tr)).clicked() && !on {
                    out.push(Command::SetPracticePart { track: tr.id.to_string() });
                }
            }
        });
        if let Some(tr) = p.part.and_then(|id| s.track(id)) {
            ui.horizontal(|ui| {
                const LEVELS: [(&str, f32); 4] = [("Mute", starfire_model::PART_OFF_DB), ("−18 dB", -18.0), ("−12 dB", -12.0), ("−6 dB", -6.0)];
                let sel = LEVELS.iter().position(|(_, db)| (db - p.part_db).abs() < 0.5).unwrap_or(usize::MAX);
                if let Some(i) = widgets::segmented(ui, t, &LEVELS.map(|l| l.0), sel, 28.0, false) {
                    out.push(Command::SetPartLevel { db: LEVELS[i].1 });
                }
            });
            ui.horizontal(|ui| {
                let (text, primary) = if v.comparing { (format!("B: hearing {} (A)", tr.name), true) } else { (format!("A: {} dimmed (A)", tr.name), false) };
                if widgets::pill_sized(ui, t, &text, primary, 28.0).on_hover_text("Press A to switch between hearing the part and practising without it").clicked() {
                    out.push(Command::ComparePart { on: !v.comparing });
                }
            });
        } else {
            note(ui, "Pick the part you are learning to dim or mute it while you play along.");
        }

        // Speed.
        label(ui, "SPEED");
        ui.horizontal(|ui| {
            const SPEEDS: [f64; 6] = [50.0, 60.0, 70.0, 80.0, 90.0, 100.0];
            let pct = (p.speed * 100.0).round();
            let sel = SPEEDS.iter().position(|x| (x - pct).abs() < 0.5).unwrap_or(usize::MAX);
            let names = SPEEDS.map(|x| format!("{x:.0}%"));
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            if let Some(i) = widgets::segmented(ui, t, &refs, sel, 28.0, false) {
                out.push(Command::SetSpeed { percent: SPEEDS[i] });
            }
        });
        let bpm = s.bpm * p.speed;
        note(
            ui,
            &if p.speed < 0.999 {
                format!("{:.0}% is {} BPM, same pitch. [ and ] change it by 5%.", p.speed * 100.0, fmt_bpm(bpm))
            } else {
                format!("Full speed, {} BPM. [ and ] change it by 5%.", fmt_bpm(bpm))
            },
        );
    });
    out
}

fn fmt_bpm(bpm: f64) -> String {
    if (bpm - bpm.round()).abs() < 0.05 { format!("{bpm:.0}") } else { format!("{bpm:.1}") }
}

/// A small toggle chip with a colour mark (the Practice card's part picker).
fn chip(ui: &mut Ui, t: &Theme, text: &str, on: bool, color: egui::Color32) -> egui::Response {
    let font = fonts::semi(12.0);
    let g = ui.painter().layout_no_wrap(text.to_string(), font.clone(), t.text);
    let size = Vec2::new(g.size().x + 30.0, 28.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let (fill, fg, stroke) = if on {
        (crate::theme::mix(t.raised, color, 0.25), t.bright, color)
    } else if resp.hovered() {
        (crate::theme::mix(t.raised, t.bright, 0.06), t.text, t.line)
    } else {
        (t.raised, t.text, t.line)
    };
    ui.painter().rect(r, CornerRadius::same(4), fill, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    let dot = Rect::from_center_size(Pos2::new(r.left() + 11.0, r.center().y), Vec2::new(4.0, 12.0));
    ui.painter().rect_filled(dot, CornerRadius::same(2), color);
    ui.painter().text(Pos2::new(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, text, font, fg);
    resp
}
