//! The Chat tab: a conversation per song, over the whole right-hand column.
//!
//! Each turn is the musician's message followed by what the assistant did, in order: its text
//! (streamed as it's written) and every tool call with its result, so you can see exactly which
//! commands ran and what each one changed. Conversations are saved per song in
//! `~/.local/state/aquafire-studio/chats/` and resume where they left off.

use crate::fonts;
use crate::theme::Theme;
use crate::widgets;
use eframe::egui::{self, Align, CornerRadius, Key, Layout, Margin, RichText, Stroke, Ui, Vec2};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The chat input's id (so a hotkey can focus it).
pub fn input_id() -> egui::Id {
    egui::Id::unique("aquafire_studio_chat_input")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Item {
    /// The assistant's words.
    Text(String),
    /// A tool call and, once it's back, its result.
    Tool { id: String, name: String, input: Value, result: Option<String>, is_error: bool },
    /// What the one-shot (Codex) path ran: each command's result.
    Ran(Vec<Result<String, String>>),
    /// A remark about the run itself.
    Notice(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum State {
    Running,
    Done,
    Failed(String),
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub request: String,
    pub when: String,
    pub items: Vec<Item>,
    pub state: State,
    pub elapsed_s: Option<f64>,
    /// Undo history length when the turn started (this run of the app only).
    #[serde(skip)]
    pub mark: Option<usize>,
    #[serde(default)]
    pub undone: bool,
}

impl Turn {
    pub fn new(request: String, mark: Option<usize>) -> Turn {
        let when = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M").to_string();
        Turn { request, when, items: Vec::new(), state: State::Running, elapsed_s: None, mark, undone: false }
    }

    /// Appends streamed text to the reply being written (or starts a new paragraph after a tool).
    pub fn push_text(&mut self, t: &str) {
        if let Some(Item::Text(s)) = self.items.last_mut() {
            s.push_str(t);
        } else {
            self.items.push(Item::Text(t.to_string()));
        }
    }

    pub fn set_result(&mut self, id: &str, text: String, err: bool) {
        for it in self.items.iter_mut().rev() {
            if let Item::Tool { id: i, result, is_error, .. } = it
                && i == id
            {
                *result = Some(text);
                *is_error = err;
                return;
            }
        }
    }

    /// The turn as plain text (clipboard, log).
    pub fn text(&self) -> String {
        let mut out = format!("You: {}\n\n", self.request);
        for it in &self.items {
            match it {
                Item::Text(s) => out.push_str(&format!("Aquafire Studio: {}\n", s.trim())),
                Item::Tool { name, input, result, is_error, .. } => {
                    out.push_str(&format!("  [{name}] {}\n", if name == "run_commands" { input["commands"].to_string() } else { input.to_string() }));
                    for l in tool_lines(name, result.as_deref(), *is_error) {
                        out.push_str(&format!("    {} {}\n", if l.ok { "✓" } else { "✗" }, l.text));
                    }
                }
                Item::Ran(rs) => {
                    for r in rs {
                        match r {
                            Ok(l) => out.push_str(&format!("  ✓ {l}\n")),
                            Err(e) => out.push_str(&format!("  ✗ {e}\n")),
                        }
                    }
                }
                Item::Notice(n) => out.push_str(&format!("  ({n})\n")),
            }
        }
        if let State::Failed(e) = &self.state {
            out.push_str(&format!("  Failed: {e}\n"));
        }
        out
    }
}

/// One song's conversation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Chat {
    /// The CLI session to resume.
    pub session: Option<String>,
    pub turns: Vec<Turn>,
}

const KEEP_TURNS: usize = 200;

fn chats_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".local/state"));
    base.join("aquafire-studio").join("chats")
}

fn chat_path(song_dir: Option<&Path>) -> PathBuf {
    let name = song_dir.and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "no-song".into());
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    chats_dir().join(format!("{safe}.json"))
}

impl Chat {
    pub fn load(song_dir: Option<&Path>) -> Chat {
        let mut c: Chat = std::fs::read_to_string(chat_path(song_dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        // A turn that was still running when the app closed.
        for t in &mut c.turns {
            if t.state == State::Running {
                t.state = State::Stopped;
            }
        }
        c
    }

    pub fn save(&mut self, song_dir: Option<&Path>) {
        if self.turns.len() > KEEP_TURNS {
            self.turns.drain(..self.turns.len() - KEEP_TURNS);
        }
        let path = chat_path(song_dir);
        let r = std::fs::create_dir_all(chats_dir()).and_then(|_| std::fs::write(&path, serde_json::to_string_pretty(self).unwrap_or_default()));
        if let Err(e) = r {
            log::warn!("could not save the chat to {}: {e}", path.display());
        }
    }

    /// Starts over: the old conversation is kept next to the new one, with a date.
    pub fn archive(&mut self, song_dir: Option<&Path>) {
        if !self.turns.is_empty() {
            let path = chat_path(song_dir);
            let stamp = jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M%S").to_string();
            let _ = std::fs::rename(&path, path.with_extension(format!("{stamp}.json")));
        }
        *self = Chat::default();
        self.save(song_dir);
    }

    pub fn running(&mut self) -> Option<&mut Turn> {
        self.turns.last_mut().filter(|t| t.state == State::Running)
    }
}

/// One line of what a tool did.
struct Line {
    ok: bool,
    text: String,
}

fn cmd_name(c: &Value) -> String {
    c.get("cmd").and_then(Value::as_str).unwrap_or("?").replace('_', " ")
}

/// A short heading for a tool call.
fn tool_title(name: &str, input: &Value, done: bool) -> String {
    match name {
        "song_state" => {
            let lv = input.get("levels").and_then(Value::as_bool).unwrap_or(true);
            format!("{} the song{}", if done { "Read" } else { "Reading" }, if lv { " and its levels" } else { "" })
        }
        "run_commands" => {
            let n = input.get("commands").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
            let names: Vec<String> = input.get("commands").and_then(Value::as_array).into_iter().flatten().map(cmd_name).collect();
            format!("{} {n} command{}: {}", if done { "Ran" } else { "Running" }, if n == 1 { "" } else { "s" }, names.join(", "))
        }
        "resolve_positions" => format!("{} positions", if done { "Checked" } else { "Checking" }),
        "undo" => if done { "Undid its changes".into() } else { "Undoing…".into() },
        other => other.replace('_', " "),
    }
}

fn tool_lines(name: &str, result: Option<&str>, is_error: bool) -> Vec<Line> {
    let Some(r) = result else { return Vec::new() };
    if is_error {
        return vec![Line { ok: false, text: r.chars().take(400).collect() }];
    }
    let Ok(v) = serde_json::from_str::<Value>(r) else { return Vec::new() };
    match name {
        "run_commands" => {
            let mut out: Vec<Line> = v["results"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|x| {
                    let ok = x["ok"].as_bool().unwrap_or(false);
                    let msg = if ok { x["result"].as_str() } else { x["error"].as_str() }.unwrap_or("").to_string();
                    Line { ok, text: if ok { msg } else { format!("{}: {msg}", cmd_name(&x["command"])) } }
                })
                .collect();
            if let Some(s) = v["skipped_after_failure"].as_array() {
                out.push(Line { ok: false, text: format!("skipped {} after that", s.len()) });
            }
            out
        }
        "resolve_positions" => v
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| {
                let pos = match &x["pos"] {
                    Value::String(s) => s.clone(),
                    o => o.to_string(),
                };
                match x["error"].as_str() {
                    Some(e) => Line { ok: false, text: format!("{pos}: {e}") },
                    None => Line { ok: true, text: format!("{pos} → bar {}{}", x["bar_beat"].as_str().unwrap_or("?"), x["section"].as_str().map(|s| format!(" ({s})")).unwrap_or_default()) },
                }
            })
            .collect(),
        "undo" => {
            let mut out: Vec<Line> = v["undone"].as_array().into_iter().flatten().map(|u| Line { ok: true, text: format!("undid {}", u.as_str().unwrap_or("")) }).collect();
            if let Some(s) = v["stopped"].as_str() {
                out.push(Line { ok: false, text: s.to_string() });
            }
            out
        }
        _ => Vec::new(),
    }
}

pub enum Action {
    Send(String),
    Stop,
    /// Take a queued request back out (its place in the queue).
    Unqueue(usize),
    NewChat,
    UndoLast,
    Copy(String),
    /// Open (true) or close the conversation over the cards.
    Open(bool),
    /// Run the assistant on another model (an id from `aquafire_studio_ai::MODELS`).
    Model(String),
}

pub struct View<'a> {
    pub t: &'a Theme,
    pub chat: &'a Chat,
    pub busy: bool,
    /// Requests waiting for the assistant to finish, in order.
    pub queued: &'a [String],
    /// The last turn's changes can still be undone (nothing was changed after them).
    pub can_undo_last: bool,
    pub suggestions: &'a [&'a str],
    pub backend: &'a str,
    /// The model in use, when it can be chosen (Claude): the header's label is then a menu.
    pub model: Option<&'a str>,
    /// What the producer is on ("Rhythm L in Song"), said in the empty input.
    pub about: &'a str,
}

const INPUT_H: f32 = 72.0;
const HEADER_H: f32 = 22.0;

/// Draws the panel in `rect` and returns what the musician did. Closed (`open` false), it is
/// only the input bar; open, the whole conversation (drawn over the cards).
pub fn panel(ui: &mut Ui, rect: egui::Rect, v: &View, input: &mut String, open: bool) -> Vec<Action> {
    let t = v.t;
    let mut acts = Vec::new();
    // A window: with its title strip while the conversation shows.
    ui.painter().extend(crate::fl::window(t, rect, open.then_some(rect.top() + HEADER_H)));
    let inner = rect.shrink(8.0);
    if !open {
        input_box(ui, v, inner, input, false, &mut acts);
        return acts;
    }
    let id = input_id();
    if ui.input(|i| i.key_pressed(Key::Escape)) && (input.is_empty() || !ui.memory(|m| m.has_focus(id))) {
        acts.push(Action::Open(false));
    }
    let header = egui::Rect::from_min_max(egui::pos2(rect.left() + 12.0, rect.top() + 1.0), egui::pos2(rect.right() - 6.0, rect.top() + HEADER_H));
    let input_rect = egui::Rect::from_min_max(egui::Pos2::new(inner.left(), inner.bottom() - INPUT_H), inner.max);
    let msgs = egui::Rect::from_min_max(egui::Pos2::new(inner.left(), header.bottom() + 8.0), egui::Pos2::new(inner.right(), input_rect.top() - 8.0));

    ui.scope_builder(egui::UiBuilder::new().max_rect(header).layout(Layout::left_to_right(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let g = crate::fl::caps(ui.painter(), "Assistant", 11.0, t.text);
        let (r, _) = ui.allocate_exact_size(Vec2::new(g.size().x, 20.0), egui::Sense::hover());
        ui.painter().galley(egui::pos2(r.left(), r.center().y - g.size().y / 2.0), g, t.text);
        match v.model {
            Some(now) => {
                let r = widgets::fl_button(ui, t, &format!("{} ▾", v.backend), None, crate::fl::Face::Up, 16.0).on_hover_text("The model the assistant runs on. A change applies from the next message.");
                egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClick).show(|ui| {
                    for (id, name, what) in aquafire_studio_ai::MODELS {
                        if widgets::menu_item(ui, t, *id == now, *name).on_hover_text(*what).clicked() && *id != now {
                            acts.push(Action::Model(id.to_string()));
                        }
                    }
                });
            }
            None => {
                ui.label(RichText::new(v.backend).font(fonts::ui(12.0)).color(t.dim));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let small = |ui: &mut Ui, text: &str| widgets::fl_button(ui, t, text, None, crate::fl::Face::Up, 16.0);
            if small(ui, "Hide").on_hover_text("Close the conversation (Esc); the input stays").clicked() {
                acts.push(Action::Open(false));
            }
            if small(ui, "New chat").on_hover_text("Start a fresh conversation for this song (the old one is kept on disk)").clicked() {
                acts.push(Action::NewChat);
            }
            if let Some(last) = v.chat.turns.last()
                && small(ui, "Copy").on_hover_text(format!("Copy the last exchange. Every exchange is also saved to {}", crate::ai_log_path().display())).clicked()
            {
                acts.push(Action::Copy(last.text()));
            }
        });
    });
    // The conversation sits in a readout.
    crate::fl::lcd_at(ui.painter(), t, msgs, false);
    let msgs = msgs.shrink2(Vec2::new(8.0, 2.0));

    ui.scope_builder(egui::UiBuilder::new().max_rect(msgs), |ui| {
        egui::ScrollArea::vertical().id_salt("chat_scroll").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible).stick_to_bottom(true).show(ui, |ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            if v.chat.turns.is_empty() {
                ui.add(egui::Label::new(RichText::new("Ask for anything you'd do with the buttons: name or split sections, cut or fade parts, loop the solo, set levels. Aquafire Studio shows every step it takes, and you can undo it all.").font(fonts::ui(13.0)).color(t.dim)).wrap().selectable(true));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for s in v.suggestions {
                        if !v.busy && widgets::pill_small(ui, t, s).clicked() {
                            acts.push(Action::Send(s.to_string()));
                        }
                    }
                });
            }
            let n = v.chat.turns.len();
            for (i, turn) in v.chat.turns.iter().enumerate() {
                draw_turn(ui, t, turn, i, i + 1 == n && v.can_undo_last, &mut acts);
            }
            for (i, q) in v.queued.iter().enumerate() {
                ui.add_space(2.0);
                bubble(ui, t, q);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if widgets::fl_button(ui, t, "Remove", None, crate::fl::Face::Up, 16.0).on_hover_text("Take this out of the queue and put it back in the input").clicked() {
                        acts.push(Action::Unqueue(i));
                    }
                    ui.label(RichText::new(if i == 0 { "Queued · next".to_string() } else { format!("Queued · {}", i + 1) }).font(fonts::ui(11.0)).color(t.dim));
                });
            }
            ui.add_space(6.0);
        });
    });

    input_box(ui, v, input_rect, input, true, &mut acts);
    acts
}

/// The input: Enter sends, Shift+Enter is a new line. `open` says whether the conversation is
/// showing; closed, an Open button sits under Send.
fn input_box(ui: &mut Ui, v: &View, input_rect: egui::Rect, input: &mut String, open: bool, acts: &mut Vec<Action>) {
    // Input: Enter sends, Shift+Enter is a new line.
    let t = v.t;
    crate::fl::lcd_at(ui.painter(), t, input_rect, false);
    ui.scope_builder(egui::UiBuilder::new().max_rect(input_rect), |ui| {
        egui::Frame::new().inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(INPUT_H - 12.0);
            ui.horizontal_top(|ui| {
                let btn_w = if open { 60.0 } else { 84.0 };
                let id = input_id();
                let focused = ui.memory(|m| m.has_focus(id));
                if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) && !input.trim().is_empty() {
                    acts.push(Action::Send(std::mem::take(input)));
                }
                // Up / Down: earlier and later requests of this conversation, as in a shell.
                // Only while the box is empty or still shows a recalled request untouched,
                // so the arrows keep moving the cursor in text being written.
                let hist_id = id.with("recall");
                let mut at: Option<usize> = ui.data(|d| d.get_temp(hist_id)).flatten();
                let mut past: Vec<&str> = Vec::new();
                for turn in &v.chat.turns {
                    if past.last() != Some(&turn.request.as_str()) {
                        past.push(&turn.request);
                    }
                }
                if at.is_some_and(|i| past.get(i).copied() != Some(input.as_str())) {
                    at = None;
                }
                if focused && (input.is_empty() || at.is_some()) && !past.is_empty() {
                    let (up, down) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, Key::ArrowUp), at.is_some() && i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)));
                    let next = match (up, down, at) {
                        (true, _, None) => Some(Some(past.len() - 1)),
                        (true, _, Some(i)) => Some(Some(i.saturating_sub(1))),
                        (_, true, Some(i)) => Some((i + 1 < past.len()).then_some(i + 1)),
                        _ => None,
                    };
                    if let Some(n) = next {
                        at = n;
                        *input = n.map(|i| past[i].to_string()).unwrap_or_default();
                        // The cursor goes to the end of what was recalled.
                        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                        let end = egui::text::CCursor::new(input.chars().count());
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                        state.store(ui.ctx(), id);
                    }
                }
                ui.data_mut(|d| d.insert_temp(hist_id, at));
                egui::ScrollArea::vertical().id_salt("chat_input_scroll").max_height(INPUT_H - 12.0).max_width(ui.available_width() - btn_w - 8.0).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(input)
                            .id(id)
                            .hint_text(RichText::new(if v.busy { "Working… Enter queues your next message".to_string() } else if v.about.is_empty() { "Say what you want…  (Enter sends, Shift+Enter for a new line, ↑ for earlier requests)".to_string() } else { format!("Ask the producer about {}…  (Enter sends, Shift+Enter for a new line)", v.about) }).color(t.dim))
                            .font(fonts::ui(13.0))
                            .text_color(t.lt)
                            .frame(egui::Frame::NONE)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                });
                ui.with_layout(Layout::top_down(Align::Max), |ui| {
                    if v.busy {
                        if widgets::pill_sized(ui, t, "Stop", false, 34.0).on_hover_text("Stop the assistant (changes it already made stay; undo them if you like). Queued messages go back into the input.").clicked() {
                            acts.push(Action::Stop);
                        }
                    } else if widgets::pill_sized(ui, t, "Send", true, 34.0).clicked() && !input.trim().is_empty() {
                        acts.push(Action::Send(std::mem::take(input)));
                    }
                    if !open {
                        ui.add_space(4.0);
                        let n = v.chat.turns.len();
                        let label = match (n, v.queued.len()) {
                            (0, 0) => "Open".to_string(),
                            (n, 0) => format!("Open · {n}"),
                            (n, q) => format!("Open · {n} +{q}"),
                        };
                        if widgets::pill_small(ui, t, &label).on_hover_text("Show the conversation over the cards").clicked() {
                            acts.push(Action::Open(true));
                        }
                    }
                });
            });
        });
    });
}

fn bubble(ui: &mut Ui, t: &Theme, text: &str) {
    let max_w = ui.available_width() * 0.78;
    let (fill, line, radius) = (t.wt, Stroke::new(1.0, t.line), CornerRadius::same(4));
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        egui::Frame::new().fill(fill).stroke(line).corner_radius(radius).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_max_width(max_w);
            // Left-aligned lines inside the right-aligned bubble.
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(text).font(fonts::ui(13.0)).color(t.bright)).wrap().selectable(true));
            });
        });
    });
}

fn draw_turn(ui: &mut Ui, t: &Theme, turn: &Turn, idx: usize, undo_here: bool, acts: &mut Vec<Action>) {
    ui.add_space(6.0);
    bubble(ui, t, &turn.request);
    for (k, it) in turn.items.iter().enumerate() {
        match it {
            Item::Text(s) if !s.trim().is_empty() => {
                // In the hardware look the assistant's words are lit like the displays.
                let (size, ink) = (13.0, t.lt);
                ui.add(egui::Label::new(RichText::new(s.trim()).font(fonts::ui(size)).color(ink)).wrap().selectable(true));
            }
            Item::Text(_) => {}
            Item::Tool { name, input, result, is_error, .. } => tool_block(ui, t, (idx, k), name, input, result.as_deref(), *is_error),
            Item::Ran(rs) => {
                for r in rs {
                    let (ok, txt) = match r {
                        Ok(l) => (true, l.as_str()),
                        Err(e) => (false, e.as_str()),
                    };
                    result_line(ui, t, ok, txt);
                }
            }
            Item::Notice(n) => {
                ui.add(egui::Label::new(RichText::new(n).font(fonts::ui(12.0)).italics().color(t.dim)).wrap().selectable(true));
            }
        }
    }
    match &turn.state {
        State::Running => {
            ui.horizontal(|ui| {
                ui.spinner();
                let working = turn.items.iter().any(|i| matches!(i, Item::Tool { result: None, .. }));
                ui.label(RichText::new(if working { "Working on the song…" } else { "Thinking…" }).font(fonts::ui(12.0)).color(t.dim));
            });
        }
        State::Failed(e) => {
            ui.add(egui::Label::new(RichText::new(format!("Something went wrong: {e}")).font(fonts::ui(13.0)).color(t.rec)).wrap().selectable(true));
        }
        State::Stopped => {
            ui.label(RichText::new("Stopped.").font(fonts::ui(12.0)).italics().color(t.dim));
        }
        State::Done => {}
    }
    if turn.state != State::Running {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let mut meta = turn.when.clone();
            if let Some(s) = turn.elapsed_s {
                meta.push_str(&format!(" · {s:.1} s"));
            }
            if turn.undone {
                meta.push_str(" · undone");
            }
            ui.label(RichText::new(meta).font(fonts::ui(11.0)).color(t.dim));
            if widgets::fl_button(ui, t, "Copy", None, crate::fl::Face::Up, 16.0).on_hover_text("Copy this exchange: the request, what the assistant said and what it did.\nTo copy part of it, drag over the text and press Ctrl+C.").clicked() {
                acts.push(Action::Copy(turn.text()));
            }
            if undo_here && widgets::pill_small(ui, t, "Undo these changes").on_hover_text("Undo everything the assistant changed in this reply").clicked() {
                acts.push(Action::UndoLast);
            }
        });
    }
    ui.add_space(4.0);
}

fn result_line(ui: &mut Ui, t: &Theme, ok: bool, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new(if ok { "✓" } else { "✗" }).font(fonts::semi(12.0)).color(if ok { t.ok } else { t.rec }));
        ui.add(egui::Label::new(RichText::new(text).font(fonts::mono_medium(12.0)).color(t.text)).wrap().selectable(true));
    });
}

fn tool_block(ui: &mut Ui, t: &Theme, key: (usize, usize), name: &str, input: &Value, result: Option<&str>, is_error: bool) {
    let (fill, line, rad) = (t.inp, Stroke::new(1.0, t.line), 3);
    egui::Frame::new().fill(fill).stroke(line).corner_radius(CornerRadius::same(rad)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if result.is_none() {
                ui.spinner();
            } else {
                ui.label(RichText::new(if is_error { "✗" } else { "●" }).font(fonts::semi(11.0)).color(if is_error { t.rec } else { t.accent }));
            }
            ui.add(egui::Label::new(RichText::new(tool_title(name, input, result.is_some())).font(fonts::semi(12.0)).color(t.dim)).wrap().selectable(true));
        });
        for l in tool_lines(name, result, is_error) {
            result_line(ui, t, l.ok, &l.text);
        }
        egui::CollapsingHeader::new(RichText::new("Details").font(fonts::ui(11.0)).color(t.dim)).id_salt(("chat_tool", key)).default_open(false).show(ui, |ui| {
            let shown = |s: String| if s.chars().count() > 6000 { format!("{}…\n(cut; {} characters in all)", s.chars().take(6000).collect::<String>(), s.chars().count()) } else { s };
            ui.label(RichText::new("sent").font(fonts::ui(10.0)).color(t.dim));
            ui.add(egui::Label::new(RichText::new(shown(serde_json::to_string_pretty(input).unwrap_or_default())).font(fonts::mono_medium(11.0)).color(t.text)).wrap().selectable(true));
            if let Some(r) = result {
                ui.label(RichText::new("got back").font(fonts::ui(10.0)).color(t.dim));
                ui.add(egui::Label::new(RichText::new(shown(r.to_string())).font(fonts::mono_medium(11.0)).color(t.text)).wrap().selectable(true));
            }
        });
    });
}
