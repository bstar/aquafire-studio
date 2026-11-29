//! The profile bar (BASELINE › Profiles): one row for picking a saved profile (a tone, a kit
//! profile) from a list, with Save, Save as…, Rename and New next to it, and the name field those
//! open below it. The Tone workbench and the Kit view share it.

use crate::fonts;
use crate::theme::Theme;
use crate::tone::dim;
use crate::widgets;
use eframe::egui::{self, RichText, Ui};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Naming {
    New,
    SaveAs,
    Rename,
}

/// The name being typed, if a name field is open.
#[derive(Default)]
pub struct State {
    pub naming: Option<(Naming, String)>,
}

pub enum Act {
    /// Switch to the saved profile called this.
    Pick(String),
    /// Overwrite the current profile with what is set now.
    Save,
    SaveAs(String),
    Rename(String),
    New(String),
}

pub struct Bar<'a> {
    pub t: &'a Theme,
    /// "tone", "kit profile": for hints.
    pub what: &'a str,
    /// The profile in use, if any.
    pub current: Option<&'a str>,
    /// Every saved profile, in order.
    pub list: &'a [String],
    /// What is set now differs from the saved profile (shows Save).
    pub changed: bool,
    /// Changes are saved as they are made (tones): no Save button.
    pub autosaved: bool,
    /// Offer New (a fresh profile with default settings).
    pub can_new: bool,
    /// Saving under a name in use replaces that profile (otherwise it is refused).
    pub overwrites: bool,
    pub width: f32,
}

fn exists(b: &Bar, name: &str) -> bool {
    b.list.iter().any(|n| n.eq_ignore_ascii_case(name.trim()))
}

/// Draws the bar; returns what was asked for.
pub fn bar(ui: &mut Ui, st: &mut State, id: &str, b: &Bar) -> Option<Act> {
    let t = b.t;
    let mut act = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let shown = b.current.unwrap_or("Not saved");
        let text = if b.changed && b.current.is_some() { format!("{shown} *") } else { shown.to_string() };
        egui::ComboBox::from_id_salt(("profiles", id))
            .selected_text(RichText::new(text).font(fonts::semi(17.0)).color(t.bright))
            .width(b.width)
            .height(420.0)
            .show_ui(ui, |ui| {
                ui.set_min_width(b.width);
                if b.list.is_empty() {
                    ui.label(RichText::new(format!("No saved {}s yet: use Save as…", b.what)).color(t.dim));
                }
                for name in b.list {
                    let on = b.current.is_some_and(|c| c.eq_ignore_ascii_case(name));
                    if ui.selectable_label(on, RichText::new(name).font(fonts::ui(15.0))).clicked() && !on {
                        act = Some(Act::Pick(name.clone()));
                    }
                }
            })
            .response
            .on_hover_text(format!("Saved {}s ({}): pick one to switch to it", b.what, b.list.len()));
        if b.changed && b.current.is_some() && !b.autosaved && widgets::pill_accent(ui, t, "Save").on_hover_text(format!("Save the changes into this {}", b.what)).clicked() {
            act = Some(Act::Save);
        }
        if widgets::pill(ui, t, "Save as…").on_hover_text(format!("Save what is set now as a new {}", b.what)).clicked() {
            st.naming = Some((Naming::SaveAs, b.current.map(|c| format!("{c} 2")).unwrap_or_default()));
        }
        if let Some(c) = b.current
            && widgets::pill(ui, t, "Rename").clicked()
        {
            st.naming = Some((Naming::Rename, c.to_string()));
        }
        if b.can_new && widgets::pill(ui, t, "New").on_hover_text(format!("A fresh {} with default settings", b.what)).clicked() {
            st.naming = Some((Naming::New, String::new()));
        }
    });
    if let Some((kind, name)) = &mut st.naming {
        let kind = *kind;
        let mut done = None;
        let taken = exists(b, name) && !(kind == Naming::Rename && b.current.is_some_and(|c| c.eq_ignore_ascii_case(name.trim())));
        let blocked = name.trim().is_empty() || (taken && (!b.overwrites || kind == Naming::Rename));
        ui.horizontal(|ui| {
            dim(ui, t, match kind {
                Naming::New => "New",
                Naming::SaveAs => "Save as",
                Naming::Rename => "Rename to",
            });
            let f = ui.add(egui::TextEdit::singleline(name).hint_text("Name").desired_width(240.0));
            if !f.has_focus() && !f.lost_focus() {
                f.request_focus();
            }
            let enter = f.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let save = crate::widgets::hw_button(ui, t, "Save", None, false, 30.0, !blocked);
            if (save.clicked() || enter) && !blocked {
                done = Some(true);
            }
            if widgets::pill(ui, t, "Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                done = Some(false);
            }
        });
        if taken {
            let note = if b.overwrites && kind != Naming::Rename { format!("Replaces the saved {} of that name.", b.what) } else { format!("There is already a {} of that name.", b.what) };
            ui.label(RichText::new(note).font(fonts::ui(12.0)).color(t.orange));
        }
        if let Some(ok) = done {
            let n = name.trim().to_string();
            if ok {
                act = Some(match kind {
                    Naming::New => Act::New(n),
                    Naming::SaveAs => Act::SaveAs(n),
                    Naming::Rename => Act::Rename(n),
                });
            }
            st.naming = None;
        }
    }
    act
}
