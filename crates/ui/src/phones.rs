//! Headphone tunings (BASELINE › Changes › 2026-12-07: headphone tunings): the Phones pill
//! in the title bar. It picks the headphones being listened on and opens their parametric
//! EQ, which is heard only: it is never in the mix, its meter or a bounce.

use crate::theme::Theme;
use crate::{App, fonts, widgets};
use aquafire_studio_devices::dsp;
use aquafire_studio_engine::Command;
use aquafire_studio_model::eq::EqEdit;
use aquafire_studio_model::headphones::{self, MAX_BANDS};
use aquafire_studio_model::{BandKind, Eq};
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Default)]
pub struct State {
    /// The name being typed (new headphones, or a new name for the ones picked).
    name: String,
    eq: crate::eq::State,
    /// What the last file read left out.
    said: String,
}

/// What the popup asked for.
enum Ask {
    Listen(Option<String>),
    Add(String),
    Rename(String),
    Remove,
    Eq(EqEdit),
    /// Read a file: into new headphones of this name (empty: the file's name), or `None`
    /// into the ones picked.
    Read(Option<String>),
    Write,
}

/// The EQ editor's command as a change to an EQ.
fn edit_of(c: &Command) -> Option<EqEdit> {
    let Command::SetEq { on, gain_db, bands, band, kind, hz, db, q, band_on, remove, clear, .. } = c else { return None };
    Some(EqEdit { on: *on, gain_db: *gain_db, bands: bands.clone(), band: *band, kind: kind.as_deref().and_then(BandKind::parse), hz: *hz, db: *db, q: *q, band_on: *band_on, remove: *remove, clear: *clear })
}

/// How far over full level `eq` can push a sound, dB (see [`headphones::headroom_db`]).
pub(crate) fn headroom_db(eq: &Eq, sr: u32) -> f32 {
    let coefs: Vec<dsp::Coefs> = eq.active_bands().map(|b| dsp::band_coefs(b, sr as f32)).collect();
    headphones::headroom_db(eq, |hz| coefs.iter().map(|c| c.response_db(sr as f32, hz)).sum())
}

/// Asks for a file with the desktop's file chooser. `Ok(None)` when cancelled.
fn pick_file(title: &str, save: Option<&str>) -> Result<Option<PathBuf>, String> {
    let mut c = std::process::Command::new("zenity");
    c.args(["--file-selection", &format!("--title={title}")]);
    if let Some(name) = save {
        c.args(["--save", "--confirm-overwrite", &format!("--filename={name}")]);
    }
    match c.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output() {
        Ok(o) if o.status.success() => {
            let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
            Ok((!p.is_empty()).then(|| PathBuf::from(p)))
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("no file chooser (zenity) is installed: use `headphone_file` with a path".into()),
        Err(e) => Err(format!("file chooser: {e}")),
    }
}

impl App {
    /// The tunings changed: hear it and keep it.
    pub(crate) fn phones_changed(&mut self) -> Result<(), String> {
        self.transport.phones.set(self.phones.heard());
        self.phones.store()
    }

    fn phones_rate(&self) -> u32 {
        self.snap.song.as_ref().map_or(48_000, |s| s.sample_rate)
    }

    /// Reads Equalizer APO text from `path` into the headphones `name` (made when there are
    /// none of that name; `None`: the ones picked). Says what happened.
    pub(crate) fn phones_read(&mut self, name: Option<&str>, path: &Path) -> Result<String, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.len() > 1_000_000 {
            return Err(format!("{} is too big to be an EQ file", path.display()));
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (eq, left) = headphones::from_apo(&text)?;
        let name = match name.map(str::trim) {
            Some("") => path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            Some(n) => n.to_string(),
            None => self.phones.current().map(|h| h.name.clone()).ok_or("no headphones are picked: give a name")?,
        };
        let n = eq.bands.len();
        let name = match self.phones.list.iter().position(|h| h.name.eq_ignore_ascii_case(&name)) {
            Some(i) => {
                self.phones.list[i].eq = eq;
                self.phones.list[i].name.clone()
            }
            None => {
                self.phones.add(&name, Some(eq))?;
                self.phones.using.clone().unwrap_or(name)
            }
        };
        self.phones_changed()?;
        let mut said = format!("{name}: {n} band{} read", if n == 1 { "" } else { "s" });
        if !left.is_empty() {
            said.push_str(&format!(". Left out: {}", left.join("; ")));
        }
        Ok(said)
    }

    /// Writes the headphones `name` (`None`: the ones picked) as Equalizer APO text.
    pub(crate) fn phones_write(&mut self, name: Option<&str>, path: &Path) -> Result<String, String> {
        let h = self.phones.of_mut(name)?;
        std::fs::write(path, headphones::to_apo(&h.eq)).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(format!("{} written to {}", h.name, path.display()))
    }

    pub(crate) fn phones_pill(&mut self, ui: &mut egui::Ui, t: &Theme) {
        let label = match self.phones.current() {
            Some(h) => format!("Phones · {}{} ▾", crate::short_label(&h.name, 18), if h.eq.on { "" } else { " · off" }),
            None => "Phones ▾".to_string(),
        };
        let resp = widgets::pill(ui, t, &label).on_hover_text("Headphone tuning: an EQ for the headphones you are listening on. It is heard only, never in the mix, its meter or a bounce.");
        let sr = self.phones_rate();
        let mut asks = Vec::new();
        let (phones, st) = (&self.phones, &mut self.phones_ui);
        egui::Popup::from_toggle_button_response(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(500.0).show(|ui| {
            let dim = |ui: &mut egui::Ui, s: &str| {
                ui.label(RichText::new(s).font(fonts::ui(12.0)).color(t.dim));
            };
            dim(ui, "Listening on");
            if ui.selectable_label(phones.using.is_none(), "No tuning (speakers, or headphones as they are)").clicked() {
                asks.push(Ask::Listen(None));
            }
            for h in &phones.list {
                let sel = phones.using.as_deref() == Some(h.name.as_str());
                if ui.selectable_label(sel, &h.name).on_hover_text(h.eq.summary()).clicked() && !sel {
                    asks.push(Ask::Listen(Some(h.name.clone())));
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut st.name).hint_text("Name, such as the model").desired_width(190.0));
                let named = !st.name.trim().is_empty();
                if widgets::hw_button(ui, t, "Add", None, false, 26.0, named).on_hover_text("New headphones with a flat EQ").clicked() {
                    asks.push(Ask::Add(st.name.trim().to_string()));
                }
                if widgets::hw_button(ui, t, "New from a file…", None, false, 26.0, true).on_hover_text("Read an Equalizer APO file (a Preamp line and Filter lines, as headphone corrections are published) into new headphones. Without a name they get the file's.").clicked() {
                    asks.push(Ask::Read(Some(st.name.trim().to_string())));
                }
            });
            let Some(h) = phones.current() else {
                if !st.said.is_empty() {
                    dim(ui, &st.said);
                }
                return;
            };
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&h.name).font(fonts::semi(14.0)).color(t.bright));
                if widgets::fl_button(ui, t, "Tuning on", Some(h.eq.on), if h.eq.on { crate::fl::Face::On } else { crate::fl::Face::Up }, 24.0).on_hover_text("Hear the headphones with or without their tuning").clicked() {
                    asks.push(Ask::Eq(EqEdit { on: Some(!h.eq.on), ..Default::default() }));
                }
                if widgets::hw_button(ui, t, "Rename", None, false, 24.0, !st.name.trim().is_empty()).on_hover_text("Give them the name typed above").clicked() {
                    asks.push(Ask::Rename(st.name.trim().to_string()));
                }
                if widgets::fl_button(ui, t, "Read a file…", None, crate::fl::Face::Up, 24.0).on_hover_text("Replace this tuning with an Equalizer APO file's").clicked() {
                    asks.push(Ask::Read(None));
                }
                if widgets::fl_button(ui, t, "Write a file…", None, crate::fl::Face::Up, 24.0).on_hover_text("Save this tuning as an Equalizer APO file").clicked() {
                    asks.push(Ask::Write);
                }
                if widgets::fl_button(ui, t, "Flat", None, crate::fl::Face::Up, 24.0).on_hover_text("Take every band out").clicked() {
                    asks.push(Ask::Eq(EqEdit { clear: true, ..Default::default() }));
                }
                if widgets::fl_button(ui, t, "Remove", None, crate::fl::Face::Up, 24.0).on_hover_text("Forget these headphones").clicked() {
                    asks.push(Ask::Remove);
                }
            });
            st.eq.max_bands = MAX_BANDS;
            let mut cmds = Vec::new();
            crate::eq::editor(ui, t, &h.eq, "headphones", &format!("Level is the preamp. Up to {MAX_BANDS} bands. Heard at once, and only by you."), t.accent, sr, &mut st.eq, &mut cmds);
            asks.extend(cmds.iter().filter_map(edit_of).map(Ask::Eq));
            let over = headroom_db(&h.eq, sr);
            if h.eq.on && over > 0.05 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("The curve reaches {over:+.1} dB: loud passages can distort.")).font(fonts::ui(12.0)).color(t.orange));
                    let to = (h.eq.gain_db - over).max(-aquafire_studio_model::eq::EQ_MAX_DB);
                    if widgets::pill_small(ui, t, &format!("Set the preamp to {to:+.1} dB")).clicked() {
                        asks.push(Ask::Eq(EqEdit { gain_db: Some(to), ..Default::default() }));
                    }
                });
            }
            if !st.said.is_empty() {
                dim(ui, &st.said);
            }
        });
        for a in asks {
            let r = match a {
                Ask::Listen(n) => self.phones.listen(n.as_deref()).and_then(|()| self.phones_changed()),
                Ask::Add(n) => self.phones.add(&n, None).and_then(|()| self.phones_changed()).map(|()| self.phones_ui.name.clear()),
                Ask::Rename(to) => match self.phones.using.clone() {
                    Some(n) => self.phones.rename(&n, &to).and_then(|()| self.phones_changed()).map(|()| self.phones_ui.name.clear()),
                    None => Ok(()),
                },
                Ask::Remove => match self.phones.using.clone() {
                    Some(n) => self.phones.remove(&n).and_then(|_| self.phones_changed()),
                    None => Ok(()),
                },
                Ask::Eq(e) => self.phones.of_mut(None).and_then(|h| h.eq.edit(&h.name.clone(), MAX_BANDS, &e)).and_then(|()| self.phones_changed()),
                Ask::Read(name) => match pick_file("Read which Equalizer APO file?", None) {
                    Ok(Some(p)) => self.phones_read(name.as_deref(), &p).map(|said| {
                        self.phones_ui.said = said;
                        self.phones_ui.name.clear();
                    }),
                    Ok(None) => Ok(()),
                    Err(e) => Err(e),
                },
                Ask::Write => {
                    let name = format!("{}.txt", self.phones.current().map(|h| h.name.replace('/', "-")).unwrap_or_default());
                    match pick_file("Write the tuning to which file?", Some(&name)) {
                        Ok(Some(p)) => self.phones_write(None, &p).map(|said| self.phones_ui.said = said),
                        Ok(None) => Ok(()),
                        Err(e) => Err(e),
                    }
                }
            };
            if let Err(e) = r {
                self.error = Some((e, Instant::now()));
            }
        }
    }
}
