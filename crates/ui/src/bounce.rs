//! Mix mode's Bounce card (BASELINE › Screens › Mix › Bounce): render the song, or each track,
//! to WAV, FLAC or MP3 in a folder the user picked. The settings are the album's, remembered in
//! `bounce.json`.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::{caps, dim, toggle_chip};
use crate::widgets::{self, badge, card};
use eframe::egui::{self, CornerRadius, Rect, RichText, Sense, Ui, Vec2};
use aquafire_studio_engine::bounce::{Container, Format, Options, Range, Report};
use std::path::{Path, PathBuf};

pub struct View<'a> {
    pub t: &'a Theme,
    pub opts: &'a Options,
    /// The song's own sample rate.
    pub song_rate: u32,
    pub loop_bars: Option<(f64, f64)>,
    /// 0–1 while a bounce runs.
    pub running: Option<f32>,
    pub choosing: bool,
    pub last: Option<&'a Result<Report, String>>,
}

pub enum Action {
    /// A setting changed (save it).
    Set(Options),
    /// Ask for the folder (and bounce once it is chosen, if `then_bounce`).
    Choose { then_bounce: bool },
    Bounce,
    /// Open a folder in the file manager.
    Open(PathBuf),
}

/// `~/Music/…` for paths under the home folder.
pub fn short_path(p: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

const QUALITIES: [(Container, &[Format]); 3] = [
    (Container::Wav, &[Format::Wav16, Format::Wav24, Format::Wav32f]),
    (Container::Flac, &[Format::Flac16, Format::Flac24]),
    (Container::Mp3, &[Format::Mp3Cbr320, Format::Mp3V0]),
];

pub fn card_ui(ui: &mut Ui, v: &View) -> Vec<Action> {
    let t = v.t;
    let mut out = Vec::new();
    let mut o = v.opts.clone();
    card(ui, t, |ui| {
        ui.horizontal(|ui| {
            crate::widgets::card_fold(ui, t, "Bounce", true);
            if let Some(f) = v.running {
                badge(ui, &format!("BOUNCING {:.0}%", f * 100.0), t.accent, t.ink);
            }
        });
        if crate::widgets::folded(ui) {
            return;
        }
        ui.add_space(6.0);

        // Where it goes.
        caps(ui, "SAVE TO", t.dim);
        ui.horizontal(|ui| {
            match &o.folder {
                Some(f) => {
                    ui.add(egui::Label::new(RichText::new(short_path(f)).font(fonts::mono(12.0)).color(t.bright)).truncate()).on_hover_text(f.display().to_string());
                }
                None => {
                    ui.label(RichText::new("No folder chosen yet").font(fonts::ui(13.0)).color(t.orange));
                }
            }
        });
        ui.horizontal(|ui| {
            let label = if v.choosing { "Choosing…" } else if o.folder.is_some() { "Change folder…" } else { "Choose folder…" };
            if widgets::pill_small(ui, t, label).clicked() && !v.choosing {
                out.push(Action::Choose { then_bounce: false });
            }
            if let Some(f) = &o.folder
                && widgets::pill_small(ui, t, "Open").on_hover_text("Show the folder in the file manager").clicked()
            {
                out.push(Action::Open(f.clone()));
            }
        });
        ui.add_space(10.0);

        // What.
        caps(ui, "WHAT", t.dim);
        let loop_name = match v.loop_bars {
            Some((a, b)) => format!("Range · bars {}–{}", aquafire_studio_engine::fmt_bar((a * 100.0).round() / 100.0), aquafire_studio_engine::fmt_bar((b * 100.0).round() / 100.0)),
            None => "Range".to_string(),
        };
        let sel = usize::from(o.range == Range::Loop);
        if let Some(i) = widgets::segmented(ui, t, &["Whole song", &loop_name], sel, 30.0, true) {
            o.range = if i == 1 { Range::Loop } else { Range::Song };
        }
        if o.range == Range::Loop && v.loop_bars.is_none() {
            dim(ui, t, "No range is set: drag in the strip left of the sections to make one, or bounce the whole song.");
        }
        ui.add_space(2.0);
        if toggle_chip(ui, t, if o.stems { "✓ Each track as its own file" } else { "Each track as its own file" }, o.stems) {
            o.stems = !o.stems;
        }
        ui.add_space(10.0);

        // Format and quality.
        caps(ui, "FORMAT", t.dim);
        let ci = QUALITIES.iter().position(|(c, _)| *c == o.format.container()).unwrap_or(0);
        if let Some(i) = widgets::segmented(ui, t, &["WAV", "FLAC", "MP3"], ci, 30.0, true)
            && i != ci
        {
            // Keep the bit depth where the new format has it (24-bit WAV → 24-bit FLAC).
            let fs = QUALITIES[i].1;
            o.format = fs.iter().copied().find(|f| f.quality() == o.format.quality()).unwrap_or(if i == 2 { Format::Mp3Cbr320 } else { fs[fs.len().min(2) - 1] });
        }
        let fs = QUALITIES[QUALITIES.iter().position(|(c, _)| *c == o.format.container()).unwrap_or(0)].1;
        let names: Vec<&str> = fs.iter().map(|f| f.quality()).collect();
        let qi = fs.iter().position(|f| *f == o.format).unwrap_or(0);
        if let Some(i) = widgets::segmented(ui, t, &names, qi, 30.0, true) {
            o.format = fs[i];
        }
        ui.add_space(10.0);

        // Sample rate and level.
        caps(ui, "SAMPLE RATE", t.dim);
        let rates: Vec<u32> = if v.song_rate == 44_100 { vec![44_100, 48_000] } else { vec![v.song_rate.max(1), 44_100] };
        let khz = |r: u32| format!("{} kHz{}", format!("{:.1}", r as f64 / 1000.0).trim_end_matches(".0"), if r == v.song_rate { " (song)" } else { "" });
        let rate_names: Vec<String> = rates.iter().map(|r| khz(*r)).collect();
        let cur = if o.rate == 0 { v.song_rate } else { o.rate };
        let ri = rates.iter().position(|r| *r == cur).unwrap_or(0);
        if let Some(i) = widgets::segmented(ui, t, &rate_names.iter().map(String::as_str).collect::<Vec<_>>(), ri, 30.0, true) {
            o.rate = if rates[i] == v.song_rate { 0 } else { rates[i] };
        }
        ui.add_space(10.0);
        caps(ui, "LEVEL", t.dim);
        let levels = [None, Some(-1.0f32), Some(-0.3f32)];
        let li = levels.iter().position(|l| *l == o.normalize_db).unwrap_or(0);
        if let Some(i) = widgets::segmented(ui, t, &["As mixed", "Peak −1 dB", "Peak −0.3 dB"], li, 30.0, true) {
            o.normalize_db = levels[i];
        }
        if o.format.dithers() {
            ui.add_space(2.0);
            if toggle_chip(ui, t, if o.dither { "✓ Dither to 16-bit" } else { "Dither to 16-bit" }, o.dither) {
                o.dither = !o.dither;
            }
        }
        ui.add_space(12.0);

        // Go.
        ui.horizontal(|ui| {
            let busy = v.running.is_some();
            let go = if busy { widgets::pill_later(ui, t, "Bouncing…") } else { widgets::pill_accent(ui, t, match (o.range == Range::Loop, o.stems) { (true, true) => "Bounce every track, range only", (true, false) => "Bounce the range", (false, true) => "Bounce every track", (false, false) => "Bounce the whole song" }).on_hover_text("Every track that is not muted (only the soloed ones, if any are)") };
            if go.clicked() && !busy {
                out.push(if o.folder.is_none() { Action::Choose { then_bounce: true } } else { Action::Bounce });
            }
            let what = if o.stems { "every audible track" } else { "the mix" };
            dim(ui, t, &format!("{what} · {}", o.format.label()));
        });
        if let Some(f) = v.running {
            let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(2), t.raised);
            ui.painter().rect_filled(Rect::from_min_size(r.min, Vec2::new(r.width() * f, r.height())), CornerRadius::same(2), t.accent);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        match v.last {
            Some(Ok(rep)) if v.running.is_none() => {
                ui.add_space(4.0);
                ui.label(RichText::new(rep.summary()).font(fonts::ui(12.0)).color(if rep.overs > 0 { t.orange } else { t.ok }));
                let dir = if rep.files.len() > 1 { rep.out.clone() } else { rep.out.parent().map(Path::to_path_buf).unwrap_or_default() };
                if widgets::pill_small(ui, t, "Show it").on_hover_text(dir.display().to_string()).clicked() {
                    out.push(Action::Open(dir));
                }
            }
            Some(Err(e)) if v.running.is_none() => {
                ui.add_space(4.0);
                ui.label(RichText::new(format!("Bounce failed: {e}")).font(fonts::ui(12.0)).color(t.rec));
            }
            _ => {}
        }
    });
    if &o != v.opts {
        out.insert(0, Action::Set(o));
    }
    out
}

/// Asks for a folder with the desktop's folder chooser. `Ok(None)` when cancelled.
pub fn pick_folder(start: &Path) -> Result<Option<PathBuf>, String> {
    let r = std::process::Command::new("zenity")
        .args(["--file-selection", "--directory", "--title=Bounce into which folder?"])
        .arg(format!("--filename={}/", start.display()))
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match r {
        Ok(o) if o.status.success() => {
            let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
            Ok((!p.is_empty()).then(|| PathBuf::from(p)))
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("no folder chooser (zenity) is installed".into()),
        Err(e) => Err(format!("folder chooser: {e}")),
    }
}
