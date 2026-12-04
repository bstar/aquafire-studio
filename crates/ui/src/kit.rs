//! The Kit view (BASELINE › Kit view): a drum track's kit in the song area. A stage with the
//! drums and the kit's microphones, a fader per microphone, the picked drum's level, EQ and
//! shape, and the whole kit's drive, smash, room distance and overhead width.

use crate::drums::{BAND_LABELS, Pad};
use crate::fonts;
use crate::theme::Theme;
use crate::tone::{caps, db, dim, knob, toggle_chip};
use crate::widgets;
use eframe::egui::{self, Align2, Color32, CornerRadius, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use aquafire_studio_engine::Command;
use crate::stage;
use aquafire_studio_model::{KIT_MICS, KIT_PARTS, KitMix, KitSetup, MicBody, MicKind, MicMix, MicModel, RoomSize, Track};
use std::time::Instant;

pub struct View<'a> {
    pub t: &'a Theme,
    pub track: &'a Track,
    pub kit_name: String,
    /// The kit's microphone channels, in order.
    pub mics: &'a [String],
    pub pads: &'a [Pad],
    /// The kit is loaded: the drums can be played.
    pub ready: bool,
    /// The album's saved kit profiles.
    pub profiles: &'a [aquafire_studio_model::KitProfile],
    /// Kit A/B is on: the kit plays untouched.
    pub untouched: bool,
    /// The one change the kit plays without right now (held), if any.
    pub without: Option<&'a str>,
    /// The song is playing: Focus is off, and Before/Now flips the live kit.
    pub playing: bool,
    pub cmp: &'a Compare,
}

/// What the COMPARE bar shows (BASELINE › Kit view › COMPARE).
#[derive(Default, Clone)]
pub struct Compare {
    pub focus: Option<aquafire_studio_engine::KitFocus>,
    pub report: Option<aquafire_studio_engine::focus::Report>,
    /// Each mic's share of its drum's sound, dB, once measured.
    pub shares: Option<[f32; KIT_MICS]>,
    /// "ready", "making", or why the loop could not be made.
    pub status: String,
    /// A snapshot to flip back to exists.
    pub has_before: bool,
    /// While the song plays: the live kit plays the Before mix.
    pub before_live: bool,
}

impl Compare {
    /// The mic's share when it is barely heard (under −20 dB of its drum's sound).
    pub fn faint(&self, mic: usize) -> Option<f32> {
        self.shares.and_then(|s| s.get(mic).copied()).filter(|s| *s < aquafire_studio_engine::focus::FAINT_DB)
    }

    /// What Focus is on, in words ("Snare"; "Whole kit" for the groove with every mic).
    pub fn name(&self) -> Option<String> {
        let f = self.focus.as_ref()?;
        Some(match (&f.mic, f.solo) {
            (Some(m), true) => format!("{} mic", aquafire_studio_model::mic_title(m)),
            (_, false) if f.part == "Overheads" || f.part == "Room" => "Whole kit".to_string(),
            _ => f.part.clone(),
        })
    }
}

/// The Focus a change is best heard in: (part, mic, only the part's own mics).
pub fn focus_for(cmd: &Command) -> Option<(usize, Option<String>, bool)> {
    let of = |p: usize| (p, None, p >= 4);
    match cmd {
        // The overheads move up and down together: heard together.
        Command::SetKitMic { mic, distance: Some(_), .. } if MicKind::of(mic) == MicKind::Overhead => Some((4, None, true)),
        Command::SetKitMic { mic, .. } => {
            let p = aquafire_studio_plugins::drummix::mic_part(mic);
            Some((p, Some(mic.clone()), p >= 4))
        }
        Command::SetDrumMix { part, .. } | Command::SetDrumShape { part, .. } => KitMix::part_index(part).map(of),
        Command::SetKitBus { room_m, width, room_size, .. } => Some(if room_m.is_some() || room_size.is_some() {
            (5, None, true)
        } else if width.is_some() {
            (4, None, true)
        } else {
            (4, None, false)
        }),
        Command::SetDrumReverb { .. } => Some((1, None, false)),
        Command::KitSetup { .. } => Some((4, None, false)),
        Command::ResetKitMix { part, change, .. } => match (change.as_deref(), part) {
            (Some(c), _) if c.starts_with("mic:") => {
                let mic = c[4..].to_string();
                let p = aquafire_studio_plugins::drummix::mic_part(&mic);
                Some((p, Some(mic), p >= 4))
            }
            (Some(c), _) if c.starts_with("part:") => KitMix::part_index(&c[5..]).map(of),
            (Some("room"), _) => Some((5, None, true)),
            (Some("overheads"), _) => Some((4, None, true)),
            (Some("reverb"), _) => Some((1, None, false)),
            (None, Some(p)) => KitMix::part_index(p).map(of),
            _ => Some((4, None, false)),
        },
        _ => None,
    }
}

/// The COMPARE bar's height in the column.
pub const BAR_H: f32 = 92.0;

/// The COMPARE bar: Focus, Before / Now / Difference, and what the change did, measured.
pub fn compare_bar(ui: &mut Ui, st: &mut State, v: &View) -> Vec<Action> {
    use aquafire_studio_engine::focus::Listen;
    let t = v.t;
    let c = v.cmp;
    let mut out = Vec::new();
    let track = || Some(v.track.name.clone());
    let at = c.focus.as_ref().and_then(|f| KIT_PARTS.iter().position(|p| *p == f.part));
    let col = part_color(t, at.unwrap_or(st.part));
    let frame = egui::Frame::new()
        .fill(t.panel)
        .stroke(Stroke::new(1.0, if c.focus.is_some() { col } else { t.line }))
        .corner_radius(CornerRadius::same(crate::fl::R as u8))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(BAR_H - 22.0);
            ui.horizontal(|ui| {
                let chart_w = 176.0;
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - chart_w - 12.0).max(200.0));
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        caps(ui, "COMPARE", t.dim);
                        if v.playing {
                            ui.label(RichText::new("Song playing").font(fonts::semi(13.0)).color(t.bright));
                            if c.has_before {
                                if toggle_chip(ui, t, "Before", c.before_live) && !c.before_live {
                                    out.push(Action::Run(Command::CompareKit { on: true, without: None, before: true }));
                                }
                                if toggle_chip(ui, t, "Now", !c.before_live) && c.before_live {
                                    out.push(Action::Run(Command::CompareKit { on: false, without: None, before: true }));
                                }
                            }
                            return;
                        }
                        if !v.ready || c.status == "making" || c.status.is_empty() {
                            ui.label(RichText::new("Focus: getting the kit's hits…").font(fonts::semi(13.0)).color(t.orange));
                            return;
                        }
                        if c.status != "ready" {
                            ui.label(RichText::new(format!("Focus can't run: {}", c.status)).font(fonts::ui(13.0)).color(t.rec));
                            return;
                        }
                        let name = c.name().unwrap_or_else(|| KIT_PARTS[st.part].to_string());
                        if toggle_chip(ui, t, &format!("Focus: {name}"), c.focus.is_some()) {
                            if c.focus.is_some() {
                                out.push(Action::Run(Command::KitFocus { track: track(), part: None, mic: None, on: false, solo: None }));
                            } else {
                                let own = st.part >= 4;
                                st.auto = Some((st.part, own));
                                out.push(Action::Run(Command::KitFocus { track: track(), part: Some(KIT_PARTS[st.part].to_string()), mic: None, on: true, solo: Some(own) }));
                            }
                        }
                        let Some(f) = &c.focus else { return };
                        ui.add_space(6.0);
                        for (to, label) in [(Listen::Before, "Before"), (Listen::Now, "Now"), (Listen::Difference, "Difference")] {
                            if toggle_chip(ui, t, label, f.listen == to) && f.listen != to {
                                st.key_hold = None;
                                out.push(Action::Run(Command::KitListen { to: Some(to.name().to_string()), matched: None }));
                            }
                        }
                        ui.add_space(6.0);
                        if toggle_chip(ui, t, "Match loudness", f.matched) {
                            out.push(Action::Run(Command::KitListen { to: None, matched: Some(!f.matched) }));
                        }
                        if toggle_chip(ui, t, if f.mic.is_some() { "Only this mic" } else { "Only its mics" }, f.solo) {
                            out.push(Action::Run(Command::KitFocus { track: track(), part: Some(f.part.clone()), mic: f.mic.clone(), on: true, solo: Some(!f.solo) }));
                        }
                        if widgets::pill_small(ui, t, "Mark").on_hover_text("Before becomes the mix as it is now: the next change is compared with this").clicked() {
                            out.push(Action::Run(Command::KitMark));
                        }
                        if f.solo && f.raised_db > 1.0 {
                            dim(ui, t, &format!("raised {:.0} dB so they can be heard", f.raised_db));
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if v.playing {
                            dim(ui, t, if c.has_before { "Hold B for Before. This is the live kit, so no two passes are the same hits: stop the song to loop one drum alone." } else { "Stop the song, then change any control: its drum loops alone here, with the sound before one key away." });
                            return;
                        }
                        if c.focus.is_none() {
                            dim(ui, t, "Change any control below and its drum loops alone, the same hits every time · hold B to hear how it was · hold D for only the difference");
                            return;
                        }
                        match &c.report {
                            None => dim(ui, t, "Measuring…"),
                            Some(r) => {
                                let (word, ink) = match r.verdict {
                                    "clear" => ("Clear", t.ok),
                                    "slight" => ("Slight", t.orange),
                                    _ if r.same && r.reason.as_deref().is_some_and(|x| x.starts_with("nothing has changed")) => ("No change yet", t.dim),
                                    _ => ("Can't be heard", t.rec),
                                };
                                ui.label(RichText::new(word).font(fonts::semi(13.0)).color(ink));
                                let rest = if word == "No change yet" { "change something, then hold B to hear how it was · D for only the difference · Esc ends".to_string() } else { r.line.strip_prefix(word).unwrap_or(&r.line).trim_start_matches([':', ' ']).to_string() };
                                ui.add(egui::Label::new(RichText::new(rest).font(fonts::ui(13.0)).color(t.text)).truncate());
                            }
                        }
                    });
                });
                // Before and now, band by band.
                let (r, _) = ui.allocate_exact_size(Vec2::new(chart_w, BAR_H - 24.0), Sense::hover());
                let p = ui.painter_at(r);
                let base = r.bottom() - 12.0;
                let h = base - r.top() - 2.0;
                p.line_segment([Pos2::new(r.left(), base), Pos2::new(r.right(), base)], Stroke::new(1.0, t.line));
                p.text(Pos2::new(r.left(), r.bottom()), Align2::LEFT_BOTTOM, "22 Hz", fonts::mono(9.0), t.dim);
                p.text(Pos2::new(r.right(), r.bottom()), Align2::RIGHT_BOTTOM, "20 k", fonts::mono(9.0), t.dim);
                if let Some(rep) = c.report.as_ref().filter(|_| c.focus.is_some() && !v.playing) {
                    p.text(Pos2::new(r.center().x, r.bottom()), Align2::CENTER_BOTTOM, "before · now", fonts::mono(9.0), t.dim);
                    let top = rep.bands.iter().map(|b| b.before_db.max(b.now_db)).fold(-120.0f32, f32::max);
                    let tall = |db: f32| ((db - (top - 42.0)) / 42.0).clamp(0.0, 1.0) * h;
                    let w = chart_w / rep.bands.len().max(1) as f32;
                    for (k, b) in rep.bands.iter().enumerate() {
                        let x = r.left() + k as f32 * w;
                        let bar = |x0: f32, db: f32, ink: Color32| {
                            let y = tall(db);
                            if y > 0.5 {
                                p.rect_filled(Rect::from_min_max(Pos2::new(x0, base - y), Pos2::new(x0 + w * 0.36, base)), CornerRadius::same(1), ink);
                            }
                        };
                        bar(x + w * 0.10, b.before_db, t.dim);
                        bar(x + w * 0.52, b.now_db, col);
                    }
                }
            });
        });
    // The loop's place in its phrase.
    if let Some(f) = c.focus.as_ref().filter(|_| !v.playing) {
        let r = frame.response.rect;
        let y = r.bottom() - 2.5;
        let (x0, x1) = (r.left() + 14.0, r.right() - 14.0);
        ui.painter().line_segment([Pos2::new(x0, y), Pos2::new(x0 + (x1 - x0) * f.progress.clamp(0.0, 1.0), y)], Stroke::new(2.0, col));
    }
    out
}

/// A mic being dragged on the stage: where the pointer took it, and its two values then
/// (close: distance and aim; overhead: height and the width; room: metres back and pan).
#[derive(Clone, Copy)]
pub struct Drag {
    mic: usize,
    from: Pos2,
    a: f32,
    b: f32,
}

#[derive(Default)]
pub struct State {
    /// The drum being shaped (an index into [`KIT_PARTS`]).
    pub part: usize,
    pub confirm_reset: Option<Instant>,
    pub profiles: crate::profiles::State,
    /// The stage's textures, made the first time it shows.
    pub art: Option<stage::Art>,
    /// The mic picked on the stage or among the faders (an index into the kit's channels).
    pub mic: Option<usize>,
    pub drag: Option<Drag>,
    /// The Focus this view last started by itself: (part, only its own mics).
    pub auto: Option<(usize, bool)>,
    /// B or D is held: what Focus played before it was.
    pub key_hold: Option<aquafire_studio_engine::focus::Listen>,
    /// B is held while the song plays: the live kit plays Before.
    pub key_before: bool,
    /// The change this view asked to hear the kit without, to let go of it again.
    pub hold: Option<String>,
    pub feet: Feet,
}

/// Which bass drum each kick lands on, when the kit has one kick and the picture two: the
/// main foot (the side away from the hi-hat) plays every hit on its own, and a hit that
/// follows another faster than one foot repeats goes to the other foot.
#[derive(Default)]
pub struct Feet {
    /// The kick's light when last looked at (a rise is a new hit).
    seen: f32,
    /// When each foot last played, in UI seconds: [hi-hat side, main side].
    hit: [Option<f64>; 2],
    /// The foot that played last.
    last: usize,
    /// The bass drum just clicked: the next hit is its.
    next: Option<usize>,
}

impl Feet {
    /// Seconds a single foot needs between hits; anything faster is shared by both.
    const ONE_FOOT_S: f64 = 0.21;
    /// How long a hit stays lit, as the pads do.
    const GLOW_S: f64 = 0.25;

    /// Takes the kick's light now and returns the light of each bass drum.
    fn step(&mut self, lit: f32, now: f64) -> [f32; 2] {
        if lit > self.seen + 0.02 {
            let at = now - (1.0 - lit as f64) * Self::GLOW_S;
            let fast = self.hit[self.last].is_some_and(|t| at - t < Self::ONE_FOOT_S);
            self.last = self.next.take().unwrap_or(if fast { 1 - self.last } else { 1 });
            self.hit[self.last] = Some(at);
        }
        self.seen = lit;
        self.hit.map(|t| t.map_or(0.0, |t| (1.0 - (now - t) / Self::GLOW_S).clamp(0.0, 1.0) as f32))
    }
}

pub enum Action {
    Run(Command),
    Hit(u8, u8),
    Close,
}

/// Each part's colour: kick, snare, toms, cymbals, overheads, room.
fn part_color(t: &Theme, part: usize) -> Color32 {
    [t.orange, t.mag, t.blue, t.cyan, t.accent, t.ok][part.min(5)]
}

const PART_HELP: [&str; 6] = [
    "Kick: the inside mic is the beater's click, the outside mic the boom.",
    "Snare: the top mic is the stick and the shell, the bottom mic the wires' sizzle.",
    "Toms: one close mic on each.",
    "Cymbals: the hi-hat's and the ride's close mics. The crashes are heard through the overheads.",
    "Overheads: the cymbals and the air of the whole kit.",
    "Room: the far mics, squashed hard and blended in under the kit.",
];

/// A microphone's short name and where it sorts among the faders.
fn mic_label(name: &str) -> (String, u8) {
    let n = name.to_lowercase();
    let side = match aquafire_studio_plugins::kit::channel_pan(name) {
        x if x < 0.0 => " L",
        x if x > 0.0 => " R",
        _ => "",
    };
    let digit = n.chars().rev().find(|c| c.is_ascii_digit()).map(|c| format!(" {c}")).unwrap_or_default();
    if n.contains("kdrum") || n.contains("kick") || n.starts_with("bd") {
        if n.contains("direct") {
            ("Kick dir".into(), 1)
        } else if n.contains("in") {
            ("Kick in".into(), 0)
        } else {
            ("Kick out".into(), 1)
        }
    } else if n.contains("snare") {
        if n.contains("direct") {
            ("Snare dir".into(), 3)
        } else if n.contains("bot") {
            ("Snare btm".into(), 3)
        } else {
            ("Snare top".into(), 2)
        }
    } else if n.contains("ftom") || n.contains("floor") {
        (format!("Floor{digit}"), 5)
    } else if n.contains("tom") {
        (format!("Tom{digit}"), 4)
    } else if n.contains("hat") || n.contains("hh") {
        ("Hat".into(), 6)
    } else if n.contains("ride") {
        ("Ride".into(), 7)
    } else if n.contains("amb") || n.contains("room") {
        (format!("Room{side}"), 9)
    } else if n.starts_with("oh") || n.contains("overhead") {
        (format!("OH{}", if side.is_empty() { " C" } else { side }), 8)
    } else {
        (name.chars().take(9).collect(), 10)
    }
}

/// A drum or cymbal of the kit: its name, whether it is a cymbal, and its part.
struct Spot {
    name: &'static str,
    cymbal: bool,
    part: usize,
}

const SPOTS: [Spot; 14] = [
    Spot { name: "Kick", cymbal: false, part: 0 },
    Spot { name: "Snare", cymbal: false, part: 1 },
    Spot { name: "Tom 1", cymbal: false, part: 2 },
    Spot { name: "Tom 2", cymbal: false, part: 2 },
    Spot { name: "Floor 1", cymbal: false, part: 2 },
    Spot { name: "Floor 2", cymbal: false, part: 2 },
    Spot { name: "Hat", cymbal: true, part: 3 },
    Spot { name: "Ride", cymbal: true, part: 3 },
    Spot { name: "Crash L", cymbal: true, part: 4 },
    Spot { name: "Crash R", cymbal: true, part: 4 },
    Spot { name: "China L", cymbal: true, part: 4 },
    Spot { name: "China R", cymbal: true, part: 4 },
    Spot { name: "Splash L", cymbal: true, part: 4 },
    Spot { name: "Splash R", cymbal: true, part: 4 },
];

/// Where the kit's picture shows a spot, in kit space ([`stage::KIT_W`] × [`stage::KIT_H`]): the
/// ellipse of its head or bronze (centre x, y, radius x, y), which lights up, and the ellipse
/// that takes its clicks (a drum's head and shell). The kit has two bass drums, so the kick has
/// two; the splashes share the small cymbal in the middle.
struct Piece {
    spot: usize,
    head: [f32; 4],
    hit: [f32; 4],
}

/// Nearest the eye first: a click goes to the first piece it lands in.
const PIECES: [Piece; 15] = [
    Piece { spot: 8, head: [388.0, 67.0, 170.0, 62.0], hit: [388.0, 67.0, 170.0, 62.0] },
    Piece { spot: 9, head: [927.0, 68.0, 156.0, 60.0], hit: [927.0, 68.0, 156.0, 60.0] },
    Piece { spot: 10, head: [215.0, 185.0, 163.0, 62.0], hit: [215.0, 185.0, 163.0, 62.0] },
    Piece { spot: 7, head: [1128.0, 175.0, 178.0, 76.0], hit: [1128.0, 175.0, 178.0, 76.0] },
    Piece { spot: 11, head: [1272.0, 255.0, 80.0, 33.0], hit: [1272.0, 255.0, 80.0, 33.0] },
    Piece { spot: 12, head: [622.0, 125.0, 50.0, 24.0], hit: [622.0, 125.0, 50.0, 26.0] },
    Piece { spot: 13, head: [714.0, 125.0, 50.0, 24.0], hit: [714.0, 125.0, 50.0, 26.0] },
    Piece { spot: 6, head: [387.0, 298.0, 105.0, 34.0], hit: [387.0, 298.0, 105.0, 34.0] },
    Piece { spot: 1, head: [668.0, 380.0, 108.0, 42.0], hit: [668.0, 420.0, 112.0, 85.0] },
    Piece { spot: 0, head: [410.0, 592.0, 165.0, 165.0], hit: [410.0, 592.0, 165.0, 165.0] },
    Piece { spot: 0, head: [915.0, 600.0, 170.0, 170.0], hit: [915.0, 600.0, 170.0, 170.0] },
    Piece { spot: 5, head: [1175.0, 335.0, 112.0, 45.0], hit: [1175.0, 430.0, 115.0, 135.0] },
    Piece { spot: 4, head: [985.0, 290.0, 97.0, 38.0], hit: [985.0, 330.0, 97.0, 75.0] },
    Piece { spot: 2, head: [572.0, 200.0, 92.0, 40.0], hit: [572.0, 255.0, 98.0, 100.0] },
    Piece { spot: 3, head: [783.0, 200.0, 95.0, 40.0], hit: [783.0, 258.0, 100.0, 102.0] },
];

/// The stage spot a kit piece ("KDrumL", "HihatOpen", "CrashRXtra"…) is played on.
fn spot_of(piece: &str) -> Option<usize> {
    let n = piece.to_lowercase();
    let right = |word: &str| n.split(word).nth(1).is_some_and(|rest| rest.starts_with('r'));
    Some(if n.contains("kdrum") || n.contains("kick") || n.starts_with("bd") {
        0
    } else if n.contains("snare") {
        1
    } else if n.contains("ftom") || n.contains("floor") {
        if n.contains('2') { 5 } else { 4 }
    } else if n.contains("tom") {
        if n.contains('2') { 3 } else { 2 }
    } else if n.contains("hat") {
        6
    } else if n.contains("ride") {
        7
    } else if n.contains("crash") {
        if right("crash") { 9 } else { 8 }
    } else if n.contains("china") {
        if right("china") { 11 } else { 10 }
    } else if n.contains("splash") {
        if right("splash") { 13 } else { 12 }
    } else {
        return None;
    })
}

/// Where a microphone's capsule is on the stage when it is left as the kit has it, in kit
/// space (overheads are above the picture, rooms in front of it).
fn mic_place(name: &str, order: u8, mix: &KitMix, m: &MicMix) -> (f32, f32) {
    let n = name.to_lowercase();
    let pan = aquafire_studio_plugins::kit::channel_pan(name);
    let two = n.contains('2');
    match order {
        0 => (410.0, 662.0),
        1 => (915.0, 676.0),
        2 => (598.0, 366.0),
        3 => (742.0, 452.0),
        4 => (if two { 850.0 } else { 505.0 }, 188.0),
        5 => if two { (1268.0, 318.0) } else { (905.0, 282.0) },
        6 => (296.0, 270.0),
        7 => (1238.0, 108.0),
        8 => (700.0 + pan * OH_SPREAD * mix.bus.width.clamp(0.0, 1.0), -45.0),
        9 => (700.0 + m.pan.unwrap_or(pan).clamp(-1.0, 1.0) * ROOM_SPREAD, ROOM_NEAR + mix.bus.room_m.clamp(0.0, 12.0) / 12.0 * ROOM_DEPTH),
        _ => (-150.0, 520.0),
    }
}

/// Kit units from the middle to an outer overhead at full width, and to a room mic panned hard.
const OH_SPREAD: f32 = 430.0;
const ROOM_SPREAD: f32 = 880.0;
/// Kit units a room mic comes towards the eye from 0 m to 12 m back.
const ROOM_DEPTH: f32 = 110.0;
/// Where a room mic's capsule is at 0 m, in kit units from the picture's top.
const ROOM_NEAR: f32 = 640.0;

fn panel<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    widgets::card(ui, t, add)
}

/// The Kit view, drawn inside the right-hand column's scroll area.
pub fn workbench(ui: &mut Ui, st: &mut State, v: &View) -> Vec<Action> {
    let mut out = Vec::new();
    let mix = v.track.midi.as_ref().map(|m| m.mix).unwrap_or_default();
    st.part = st.part.min(KIT_PARTS.len() - 1);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = crate::CARD_GAP;
        let part0 = st.part;
        // The one change to hear the kit without, while something is held.
        let mut want: Option<String> = None;
        header(ui, st, v, &mix, &mut out);
        panel(ui, v.t, |ui| {
            ui.horizontal(|ui| {
                widgets::card_fold(ui, v.t, "Stage", true);
            });
            if widgets::folded(ui) {
                return;
            }
            stage(ui, st, v, &mix, &mut out, &mut want);
        });
        mic_panel(ui, st, v, &mix, &mut out);
        mics(ui, st, v, &mix, &mut out);
        drum(ui, st, v, &mix, &mut out);
        bus(ui, v, &mix, &mut out);
        reverb(ui, v, &mix, &mut out);
        changes(ui, v, &mix, &mut out, &mut want);
        if want != st.hold {
            out.push(Action::Run(Command::CompareKit { on: want.is_some(), without: want.clone(), before: false }));
            st.hold = want;
        }
        // Focus follows the drum that is picked.
        if let Some(f) = &v.cmp.focus
            && st.part != part0
            && f.part != KIT_PARTS[st.part]
        {
            let own = st.part >= 4;
            st.auto = Some((st.part, own));
            out.push(Action::Run(Command::KitFocus { track: Some(v.track.name.clone()), part: Some(KIT_PARTS[st.part].to_string()), mic: None, on: true, solo: Some(own) }));
        }
    });
    out
}

fn place_cmd(v: &View, mic: &str, distance: Option<f32>, position: Option<f32>, pan: Option<f32>) -> Action {
    Action::Run(Command::SetKitMic { track: v.track.name.clone(), mic: mic.to_string(), level: None, mute: None, solo: None, flip: None, pan, model: None, distance, position })
}

fn bus_cmd(v: &View, room_m: Option<f32>, width: Option<f32>, room_size: Option<RoomSize>) -> Action {
    Action::Run(Command::SetKitBus { track: v.track.name.clone(), drive: None, smash: None, room_m, width, room_size: room_size.map(|r| r.id().to_string()) })
}

/// How far a close mic is drawn from its own place along its boom, in pixels (the near side
/// has less room than the far side), and back.
fn along_px(distance: f32) -> f32 {
    let d = distance.clamp(-1.0, 1.0);
    if d < 0.0 { d * 12.0 } else { d * 38.0 }
}

fn along_inv(px: f32) -> f32 {
    (if px < 0.0 { px / 12.0 } else { px / 38.0 }).clamp(-1.0, 1.0)
}

/// How far an overhead is drawn from its own place for its height, in pixels.
const OH_PX: f32 = 22.0;

/// A placement value from a drag: two decimals, and the kit's own when it is nearly there.
fn settle(x: f32) -> f32 {
    let x = (x * 100.0).round() / 100.0;
    if x.abs() < 0.04 { 0.0 } else { x }
}

/// What moving a mic does, in words ("" where the kit has it).
fn words(name: &str, mix: &KitMix, m: &MicMix) -> String {
    if MicKind::of(name) == MicKind::Room {
        return match mix.bus.room_m {
            x if x >= 6.0 => "much later, darker, softer".into(),
            x if x >= 1.0 => "later, darker".into(),
            _ => String::new(),
        };
    }
    aquafire_studio_plugins::drummix::place_words(name, m.distance, m.position)
}

fn header(ui: &mut Ui, st: &mut State, v: &View, mix: &KitMix, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, |ui| {
    ui.horizontal(|ui| {
        widgets::card_fold(ui, t, "Kit sound", true);
        ui.label(RichText::new(format!("{} · {} · {} mics", v.track.name, v.kit_name, v.mics.len())).font(fonts::ui(12.0)).color(t.dim));
        if !v.ready {
            widgets::badge(ui, "LOADING", t.raised, t.orange);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::pill_small(ui, t, "Close").on_hover_text("Back to the tab you came from").clicked() {
                out.push(Action::Close);
            }
            // A/B: hear the kit with none of this view's changes, to tell what they do.
            if !mix.is_flat() || v.untouched {
                let label = if v.untouched { "A/B · hearing it untouched" } else { "A/B · hear it untouched" };
                // Your kit sound vs the kit untouched (no levels, EQ, shapes, mic models, room,
                // drive or reverb), live while it plays. Nothing is changed or saved.
                if toggle_chip(ui, t, label, v.untouched) {
                    out.push(Action::Run(Command::CompareKit { on: !v.untouched, without: None, before: false }));
                }
            }
            let changed = KitMix { reverb: Default::default(), ..*mix } != KitMix::default();
            if changed {
                let armed = st.confirm_reset.is_some_and(|at| at.elapsed().as_secs_f32() < 4.0);
                if toggle_chip(ui, t, if armed { "Click again: the kit's own sound" } else { "Reset the kit" }, armed) {
                    if armed {
                        st.confirm_reset = None;
                        out.push(Action::Run(Command::ResetKitMix { track: v.track.name.clone(), part: None, change: None }));
                    } else {
                        st.confirm_reset = Some(Instant::now());
                    }
                }
                if armed {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                }
            }
        });
    });
    if widgets::folded(ui) {
        return;
    }
    profile_rows(ui, st, v, mix, out);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        caps(ui, "SETUP", t.dim);
        for k in KitSetup::ALL {
            let tip = format!("{} Replaces the mics, the drums' balance, the room and the whole-kit row; the reverb stays. Undo brings your mix back.", k.about());
            if widgets::pill_small(ui, t, k.name()).on_hover_text(tip).clicked() {
                out.push(Action::Run(Command::KitSetup { track: v.track.name.clone(), setup: k.id().to_string() }));
            }
        }
        dim(ui, t, "A whole kit in one click · What changed, at the bottom, lists what it did");
    });
    });
}

/// The kit profile in use (Save, Save as…, Rename).
fn profile_rows(ui: &mut Ui, st: &mut State, v: &View, mix: &KitMix, out: &mut Vec<Action>) {
    let t = v.t;
    let Some(m) = v.track.midi.as_ref() else { return };
    let Some(file) = m.instrument.kit() else { return };
    let names: Vec<String> = v.profiles.iter().map(|p| p.name.clone()).collect();
    let current = m.profile.as_deref();
    let saved = current.and_then(|c| v.profiles.iter().find(|p| p.name.eq_ignore_ascii_case(c)));
    let changed = current.is_some() && saved.is_none_or(|p| p.mix != *mix || &p.kit != file);
    let track = v.track.name.clone();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        caps(ui, "PROFILE", t.dim);
        let bar = crate::profiles::Bar {
            t,
            what: "kit profile",
            current,
            list: &names,
            changed,
            autosaved: false,
            can_new: false,
            overwrites: true,
            width: 240.0,
        };
        ui.vertical(|ui| {
            if let Some(a) = crate::profiles::bar(ui, &mut st.profiles, "kit", &bar) {
                out.push(Action::Run(match a {
                    crate::profiles::Act::Pick(name) => Command::OpenKitProfile { track: track.clone(), name },
                    crate::profiles::Act::Save => Command::SaveKitProfile { track: track.clone(), name: current.unwrap_or_default().to_string() },
                    crate::profiles::Act::SaveAs(name) | crate::profiles::Act::New(name) => Command::SaveKitProfile { track: track.clone(), name },
                    crate::profiles::Act::Rename(to) => Command::RenameKitProfile { from: current.unwrap_or_default().to_string(), to },
                }));
            }
        });
    });
}

/// How a mic looks when it is left as the kit recorded it: by where it sorts ([`mic_label`]).
fn own_body(order: u8) -> MicBody {
    match order {
        0 => MicBody::Kick,
        1 | 9 => MicBody::Large,
        4 | 5 => MicBody::BigDynamic,
        6..=8 => MicBody::Pencil,
        _ => MicBody::Dynamic,
    }
}

/// The mic models to pick from, with the kit's own first. Returns the pick.
fn model_menu(ui: &mut Ui, t: &Theme, now: Option<MicModel>) -> Option<Option<MicModel>> {
    let mut pick = None;
    ui.set_min_width(300.0);
    ui.label(RichText::new("SOUNDS LIKE").font(fonts::semi(11.0)).color(t.dim));
    if ui.selectable_label(now.is_none(), "The kit's own mic").on_hover_text("As the kit was recorded").clicked() {
        pick = Some(None);
    }
    let groups: [(&str, &[MicBody]); 4] = [
        ("Dynamics", &[MicBody::Dynamic, MicBody::BigDynamic]),
        ("Kick", &[MicBody::Kick]),
        ("Condensers", &[MicBody::Large, MicBody::Pencil]),
        ("Ribbons", &[MicBody::Ribbon]),
    ];
    for (name, bodies) in groups {
        ui.separator();
        ui.label(RichText::new(name).font(fonts::ui(11.0)).color(t.dim));
        for m in MicModel::ALL.into_iter().filter(|m| bodies.contains(&m.body())) {
            if ui.selectable_label(now == Some(m), m.name()).on_hover_text(m.about()).clicked() {
                pick = Some(Some(m));
            }
        }
    }
    pick
}

/// The stage: the live room seen from the front (BASELINE › Kit view › Stage). The kit stands on
/// the rug; its close mics are on stands among the drums, the overheads hang above it, the room
/// mics stand in front, nearer the eye the further back they are.
fn stage(ui: &mut Ui, st: &mut State, v: &View, mix: &KitMix, out: &mut Vec<Action>, want: &mut Option<String>) {
    let t = v.t;
    let w = ui.available_width();
    let h = (w / stage::ROOM_ASPECT).clamp(420.0, 860.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let p = ui.painter_at(rect);
    let art = st.art.get_or_insert_with(|| stage::Art::new(ui.ctx()));
    // Kit space to the screen: the kit's picture, most of the stage high, its feet on the rug.
    // On whole pixels, so its picture is drawn pixel for pixel.
    let ppp = ui.ctx().pixels_per_point();
    let snap = |x: f32| (x * ppp).round() / ppp;
    let u = snap((h * 0.70 / stage::KIT_H).min(w * 0.78 / stage::KIT_W) * stage::KIT_W) / stage::KIT_W;
    let kit_rect = Rect::from_min_size(Pos2::new(snap(rect.center().x - stage::KIT_W * u / 2.0), snap(rect.bottom() - h * 0.07 - stage::KIT_H * u)), Vec2::new(stage::KIT_W * u, snap(stage::KIT_H * u)));
    art.fit(ui.ctx(), rect.width(), kit_rect.width());
    let art = &*art;
    let at = |x: f32, y: f32| kit_rect.min + Vec2::new(x, y) * u;
    stage::room(&p, art, rect);
    for m in [6.0, 12.0] {
        stage::mark(&p, rect, at(0.0, ROOM_NEAR + m / 12.0 * ROOM_DEPTH).y, &format!("+{m:.0} m"));
    }
    // The stands behind the kit are known only once the mics are placed, further down.
    let behind = p.add(egui::Shape::Noop);
    let mut back: Vec<egui::Shape> = Vec::new();
    stage::kit(&p, art, kit_rect);
    p.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0, t.line), egui::StrokeKind::Inside);
    let help = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 30.0));
    p.rect_filled(help, CornerRadius::same(4), Color32::from_black_alpha(130));
    p.text(Pos2::new(rect.left() + 16.0, rect.top() + 15.0), Align2::LEFT_CENTER, "Click a drum to hear it · drag any mic to move it · click a mic to choose which it is · hold Alt on a changed mic to hear the kit's own", fonts::ui(12.0), stage::rgb(0xcfc8b4));

    // The drums and cymbals: what just played, what is picked, what the pointer is on.
    let mut lit = [0.0f32; SPOTS.len()];
    let mut key = [None; SPOTS.len()];
    for pad in v.pads {
        if let Some(i) = spot_of(&pad.name) {
            lit[i] = lit[i].max(pad.lit);
            key[i].get_or_insert(pad.key);
        }
    }
    let inside = |e: &[f32; 4], q: Pos2| -> f32 {
        let d = (q - at(e[0], e[1])) / u;
        ((d.x / e[2]).powi(2) + (d.y / e[3]).powi(2)).sqrt()
    };
    let resp = ui.interact(kit_rect, ui.scope_id().with("kit_pieces"), Sense::click());
    let over = resp.hover_pos().and_then(|q| PIECES.iter().position(|pc| key[pc.spot].is_some() && inside(&pc.hit, q) <= 1.0));
    if let (true, Some(i), Some(q)) = (v.ready && ui.input(|i| i.pointer.primary_pressed()), over, resp.hover_pos()) {
        let sp = PIECES[i].spot;
        // Harder towards the middle.
        if let Some(k) = key[sp] {
            out.push(Action::Hit(k, (127.0 - inside(&PIECES[i].hit, q).min(1.0) * 60.0).round() as u8));
        }
        st.part = SPOTS[sp].part;
        if sp == 0 {
            // A clicked bass drum is the one that lights.
            st.feet.next = Some((PIECES[i].head[0] > stage::KIT_W / 2.0) as usize);
        }
    }
    // One kick in the kit, two bass drums in the picture: the feet share the hits.
    let feet = st.feet.step(lit[0], ui.input(|i| i.time));
    for (i, pc) in PIECES.iter().enumerate().rev() {
        let sp = &SPOTS[pc.spot];
        if key[pc.spot].is_none() {
            continue;
        }
        let (c, r) = (at(pc.head[0], pc.head[1]), Vec2::new(pc.head[2], pc.head[3]) * u);
        let glow = if pc.spot == 0 { feet[(pc.head[0] > stage::KIT_W / 2.0) as usize] } else { lit[pc.spot] };
        stage::lit(&p, c, r, sp.cymbal, glow);
        stage::outline(&p, c, r, (st.part == sp.part).then_some(part_color(t, sp.part)), over == Some(i));
    }
    if let Some(i) = over {
        let name = SPOTS[PIECES[i].spot].name;
        resp.on_hover_text_at_pointer(format!("{name}: click to play (harder towards the middle); its controls show below"));
    }
    if lit.iter().any(|l| *l > 0.0) {
        ui.ctx().request_repaint();
    }

    // Microphones, then their tags over everything.
    if !ui.input(|i| i.pointer.any_down()) {
        st.drag = None;
    }
    let alt = ui.input(|i| i.modifiers.alt);
    let overheads: Vec<(usize, &String)> = v.mics.iter().enumerate().take(KIT_MICS).filter(|(_, n)| mic_label(n).1 == 8).collect();
    let mut tags = Vec::new();
    for (i, name) in v.mics.iter().enumerate().take(KIT_MICS) {
        let part = aquafire_studio_plugins::drummix::mic_part(name);
        // The piece a channel belongs to: its own drum, or the nearest of its part.
        let piece_near = |q: Pos2| {
            let own = spot_of(name);
            PIECES
                .iter()
                .filter(|pc| own.map_or(SPOTS[pc.spot].part == part, |k| pc.spot == k))
                .min_by(|a, b| at(a.head[0], a.head[1]).distance(q).total_cmp(&at(b.head[0], b.head[1]).distance(q)))
        };
        // A direct channel is a finished sample, not a mic on a stand: a tag on its drum.
        if name.to_lowercase().contains("direct") {
            if let Some(pc) = piece_near(kit_rect.center()) {
                let on = st.mic == Some(i) && st.part == part;
                let mut text = format!("{} sample", KIT_PARTS[part]);
                if let Some(x) = mix.mics[i].model {
                    text += &format!(" · {}", x.short());
                }
                let r = stage::tag(&p, at(pc.head[0], pc.head[1]), &text, part_color(t, part), on);
                let resp = ui.interact(r.expand(4.0), ui.scope_id().with(("kit_direct", i)), Sense::click()).on_hover_text(format!("{name}: a finished sample of the {}, mixed in with its mics. Where a drum has one it is most of what is heard. Click to choose what it sounds like, below.", KIT_PARTS[part].to_lowercase()));
                if resp.clicked() {
                    st.part = part;
                    st.mic = Some(i);
                }
            }
            continue;
        }
        let (label, order) = mic_label(name);
        let kind = match order {
            8 => MicKind::Overhead,
            9 => MicKind::Room,
            _ => MicKind::Close,
        };
        let m = mix.mics[i];
        let pan0 = aquafire_studio_plugins::kit::channel_pan(name);
        let own_at = {
            let (x, y) = mic_place(name, order, &KitMix::default(), &MicMix::default());
            at(x, y)
        };
        let drum = piece_near(own_at).map(|pc| (at(pc.head[0], pc.head[1]), pc.head[2] * u));
        // Towards the drum, across it, and how far across the head it can point.
        let aim0 = drum.map(|(dc, _)| dc - own_at).filter(|d| d.length() > 4.0).map_or(Vec2::new(0.0, -1.0), |d| d.normalized());
        let across = Vec2::new(-aim0.y, aim0.x);
        let reach = drum.map_or(24.0, |(dc, r)| (r * 0.8).min((dc - own_at).length() * 0.7 + 6.0));
        // Where its capsule is and the spot on the head it points at.
        let geo = |mix: &KitMix, m: &MicMix| -> (Pos2, Option<Pos2>) {
            let (x, y) = mic_place(name, order, mix, m);
            let base = at(x, y);
            match kind {
                MicKind::Overhead => (base - Vec2::new(0.0, m.distance.clamp(-1.0, 1.0) * OH_PX), None),
                MicKind::Room => (base, None),
                MicKind::Close => {
                    let c = base - aim0 * along_px(m.distance);
                    (c, drum.map(|(dc, _)| dc + across * reach * (m.position.clamp(-1.0, 1.0) + 1.0) / 2.0))
                }
            }
        };
        let (c, target) = geo(mix, &m);
        let (ghost, _) = geo(&KitMix::default(), &MicMix::default());
        let col = part_color(t, part);
        let silent = mix.mic_values()[i][1] < 0.5;
        let hit = Rect::from_center_size(c, Vec2::new(34.0, 34.0));
        let resp = ui.interact(hit, ui.scope_id().with(("kit_mic", i)), Sense::click_and_drag());
        if resp.clicked() || resp.secondary_clicked() || resp.drag_started() {
            st.part = part;
            st.mic = Some(i);
        }
        if resp.drag_started() {
            if let Some(from) = resp.interact_pointer_pos() {
                let (a, b) = match kind {
                    MicKind::Close => (m.distance, m.position),
                    MicKind::Overhead => (m.distance, mix.bus.width),
                    MicKind::Room => (mix.bus.room_m, m.pan.unwrap_or(pan0)),
                };
                st.drag = Some(Drag { mic: i, from, a, b });
            }
        }
        if let (true, Some(d), Some(pos)) = (resp.dragged(), st.drag.filter(|d| d.mic == i), resp.interact_pointer_pos()) {
            let dv = pos - d.from;
            match kind {
                MicKind::Close => {
                    let nd = settle(along_inv(along_px(d.a) - dv.dot(aim0)));
                    let np = settle((d.b + dv.dot(across) / reach * 2.0).clamp(-1.0, 1.0));
                    if nd != m.distance || np != m.position {
                        out.push(place_cmd(v, name, Some(nd), Some(np), None));
                    }
                }
                MicKind::Overhead => {
                    // Up the screen is higher; the overheads move together.
                    let h = settle((d.a - dv.y / OH_PX).clamp(-1.0, 1.0));
                    if dv.y.abs() > 5.0 || d.a != m.distance {
                        for (k, n) in &overheads {
                            if mix.mics[*k].distance != h {
                                out.push(place_cmd(v, n, Some(h), None, None));
                            }
                        }
                    }
                    let w = ((d.b + dv.x * pan0 / (OH_SPREAD * u)).clamp(0.0, 1.0) * 100.0).round() / 100.0;
                    if pan0 != 0.0 && (dv.x.abs() > 5.0 || d.b != mix.bus.width) && w != mix.bus.width {
                        out.push(bus_cmd(v, None, Some(w), None));
                    }
                }
                MicKind::Room => {
                    // Down the screen is towards the eye: further back from the kit, to 12 m.
                    let back = ((d.a + dv.y / (ROOM_DEPTH * u) * 12.0).clamp(0.0, 12.0) * 10.0).round() / 10.0;
                    if back != mix.bus.room_m {
                        out.push(bus_cmd(v, Some(back), None, None));
                    }
                    let pan = ((d.b + dv.x / (ROOM_SPREAD * u)).clamp(-1.0, 1.0) * 100.0).round() / 100.0;
                    if (dv.x.abs() > 8.0 || m.pan.is_some()) && (pan - m.pan.unwrap_or(pan0)).abs() > 0.004 {
                        out.push(place_cmd(v, name, None, None, Some(pan)));
                    }
                }
            }
        }
        if resp.double_clicked() {
            // Back where the kit has it.
            match kind {
                MicKind::Close => out.push(place_cmd(v, name, Some(0.0), Some(0.0), None)),
                MicKind::Overhead => {
                    for (_, n) in &overheads {
                        out.push(place_cmd(v, n, Some(0.0), None, None));
                    }
                    out.push(bus_cmd(v, None, Some(1.0), None));
                }
                MicKind::Room => {
                    out.push(bus_cmd(v, Some(0.0), None, None));
                    out.push(place_cmd(v, name, None, None, Some(2.0)));
                }
            }
        }
        let changed = m != MicMix::default();
        let picked = st.part == part;
        let hot = resp.hovered() || resp.dragged();
        if hot && alt && changed {
            *want = Some(format!("mic:{name}"));
        }
        // A moved mic leaves a ghost where the kit has it.
        if ghost.distance(c) > 3.0 {
            let faint = Color32::from_white_alpha(90);
            p.line_segment([ghost, c], Stroke::new(1.0, Color32::from_white_alpha(60)));
            p.circle_stroke(ghost, 8.0, Stroke::new(1.5, faint));
        }
        // Where on the head it points, once that is not the kit's own (or while it is held).
        if let Some(q) = target.filter(|_| m.position != 0.0 || resp.dragged()) {
            p.line_segment([c, q], Stroke::new(1.0, col.gamma_multiply(0.5)));
            p.circle_filled(q, 3.5, col);
            p.circle_stroke(q, 3.5, Stroke::new(1.0, Color32::from_black_alpha(160)));
        }
        // A mic that carries next to nothing of its drum is drawn faint.
        let faint = !silent && v.cmp.faint(i).is_some();
        let sprite = match kind {
            MicKind::Overhead => stage::Sprite::Overhead,
            MicKind::Room => stage::Sprite::Condenser,
            MicKind::Close => stage::Sprite::of(m.model.map_or(own_body(order), |x| x.body())),
        };
        let placed = stage::Placed {
            sprite,
            head: c,
            scale: u * match kind {
                MicKind::Overhead => 0.9,
                // Nearer the eye is larger.
                MicKind::Room => 0.9 + mix.bus.room_m.clamp(0.0, 12.0) / 12.0 * 0.3,
                MicKind::Close => match sprite {
                    stage::Sprite::Clip => 0.75,
                    stage::Sprite::Kick => 0.8,
                    _ => 0.9,
                },
            },
            flip: match kind {
                MicKind::Overhead => pan0 > 0.0,
                MicKind::Room => m.pan.unwrap_or(pan0) < 0.0,
                MicKind::Close => aim0.x < -0.2,
            },
            floor: sprite.stands().then(|| at(0.0, if kind == MicKind::Overhead { 772.0 } else { 748.0 }).y),
            tint: if silent {
                Color32::from_gray(96)
            } else if faint {
                Color32::from_white_alpha(110)
            } else {
                Color32::WHITE
            },
        };
        if sprite.stands() {
            // The stand is behind the drums; the mic itself shows over them.
            if let Some(f) = placed.foot() {
                back.push(stage::foot_shadow(f, 26.0 * placed.scale));
            }
            back.push(placed.whole(art));
            p.add(placed.top(art));
        } else {
            p.add(placed.whole(art));
        }
        if hot || picked {
            p.circle_stroke(c, 17.0, Stroke::new(2.0, if hot { Color32::WHITE } else { col }));
        }
        if silent {
            stage::muted(&p, c, t.rec);
        }
        if changed {
            let dot = c + Vec2::new(12.0, -12.0);
            p.circle_filled(dot, 4.5, t.orange);
            p.circle_stroke(dot, 4.5, Stroke::new(1.0, Color32::from_black_alpha(180)));
        }
        let place = match kind {
            MicKind::Room if mix.bus.room_m > 0.0 => format!("{:.1} m back", mix.bus.room_m),
            _ => m.place_text(kind),
        };
        let mut text = label.clone();
        if let Some(x) = m.model {
            text += &format!(" · {}", x.short());
        }
        if !place.is_empty() {
            text += &format!(" · {place}");
        }
        if m.level != 0.0 && !silent {
            text += &format!(" {:+.0}", m.level);
        }
        if faint {
            text += " · barely heard";
        }
        let does = words(name, mix, &m);
        if hot && !does.is_empty() {
            text += &format!(" · {does}");
        }
        if want.as_deref() == Some(&format!("mic:{name}")) {
            text = format!("{label} · the kit's own, while Alt is held");
        }
        // Over the overheads and rooms; behind a close mic, away from its drum.
        let tag_at = match kind {
            MicKind::Overhead => c - Vec2::new(0.0, 30.0),
            MicKind::Room => c - Vec2::new(0.0, 62.0 * placed.scale),
            MicKind::Close => c - aim0 * 30.0,
        };
        tags.push((tag_at, text, col, picked || hot));
        let sounds = m.model.map_or("the kit's own mic".to_string(), |x| format!("a {}", x.name()));
        let tip = match kind {
            MicKind::Room => format!("{label} room mic, {:.1} m back, sounds like {sounds}. Drag down, towards you: further back from the kit is later, darker and softer. Drag sideways for its place left to right.", mix.bus.room_m),
            MicKind::Overhead => format!("{label}, sounds like {sounds}. Drag up or down for the height: low is bright, dry cymbals; high is the whole kit, softer. Drag sideways for the width ({:.0}%).", mix.bus.width * 100.0),
            MicKind::Close => format!("{name}, sounds like {sounds}. Drag away from its drum: nearer is fatter with more hit, further is thinner. Drag across the drum: the middle is thud and stick, the edge rings."),
        } + " Click to choose the mic · double-click for the kit's own place · hold Alt to hear the kit's own here.";
        let cursor = if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab };
        let resp = resp.on_hover_cursor(cursor);
        let resp = resp.on_hover_text(tip);
        let pick = egui::Popup::from_toggle_button_response(&resp).show(|ui| model_menu(ui, t, m.model)).and_then(|r| r.inner);
        let mut pick = pick;
        resp.context_menu(|ui| {
            if let Some(x) = model_menu(ui, t, m.model) {
                pick = Some(x);
                ui.close();
            }
        });
        if let Some(model) = pick {
            out.push(Action::Run(mic_model_cmd(v, name, model)));
        }
    }
    p.set(behind, egui::Shape::Vec(back));
    for (at, text, col, bright) in tags {
        stage::tag(&p, at, &text, col, bright);
    }
}
/// The picked mic: which it sounds like, where it stands, and the curve that makes.
fn mic_panel(ui: &mut Ui, st: &mut State, v: &View, mix: &KitMix, out: &mut Vec<Action>) {
    let t = v.t;
    let mut of_part: Vec<usize> = (0..v.mics.len().min(KIT_MICS)).filter(|i| aquafire_studio_plugins::drummix::mic_part(&v.mics[*i]) == st.part).collect();
    // A direct sample first; and the mic picked to begin with is the one that is heard most.
    of_part.sort_by_key(|i| !v.mics[*i].to_lowercase().contains("direct"));
    let loudest = v.cmp.shares.and_then(|s| of_part.iter().copied().max_by(|a, b| s[*a].total_cmp(&s[*b])));
    let Some(i) = st.mic.filter(|i| of_part.contains(i)).or(loudest).or(of_part.first().copied()) else { return };
    let name = &v.mics[i];
    let m = mix.mics[i];
    let kind = MicKind::of(name);
    let col = part_color(t, st.part);
    panel(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "Picked microphone", true);
            dim(ui, t, &format!("{} · which mic it sounds like, where it stands", aquafire_studio_model::mic_title(name)));
        });
        if widgets::folded(ui) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for k in &of_part {
                let changed = mix.mics[*k] != MicMix::default();
                let mut label = aquafire_studio_model::mic_title(&v.mics[*k]);
                if v.cmp.faint(*k).is_some() {
                    label += " (barely heard)";
                }
                if toggle_chip(ui, t, &if changed { format!("{label} •") } else { label }, *k == i) {
                    st.mic = Some(*k);
                }
            }
            if m != MicMix::default() && widgets::pill_small(ui, t, "Kit's own").on_hover_text("This mic back as the kit has it: model, place, level, pan and polarity").clicked() {
                out.push(Action::Run(Command::ResetKitMix { track: v.track.name.clone(), part: None, change: Some(format!("mic:{name}")) }));
            }
        });
        // The note keeps its two lines whether it is there or not: it comes and goes as a fader
        // moves, and nothing below may jump while a control is held.
        let (slot, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
        if let Some(share) = v.cmp.faint(i) {
            let drum = KIT_PARTS[st.part].to_lowercase();
            let carried = loudest.filter(|k| *k != i).map(|k| format!(" {} carries it.", aquafire_studio_model::mic_title(&v.mics[k]))).unwrap_or_default();
            let text = if share <= -100.0 {
                format!("Barely heard: this mic picks up nothing of the {drum} in this kit, so nothing done to it can be heard.{carried}")
            } else {
                format!("Barely heard: this mic is {:.0} dB under the rest of the {}, so changes to it are hard to notice.{carried} Loop it with Only this mic to hear it alone.", -share, if st.part >= 4 { "kit".to_string() } else { format!("{drum} sound") })
            };
            ui.scope_builder(egui::UiBuilder::new().max_rect(slot).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                ui.label(RichText::new(text).font(fonts::ui(13.0)).color(t.orange));
            });
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.vertical(|ui| {
                ui.set_width(190.0);
                // As tall as the words on the right ever get, so turning a knob moves nothing.
                ui.set_min_height(164.0);
                ui.add_space(8.0);
                ui.label(RichText::new("SOUNDS LIKE").font(fonts::semi(11.0)).color(t.dim));
                let r = widgets::pill_small(ui, t, m.model.map_or("The kit's own mic", |x| x.name())).on_hover_text(m.model.map_or("As the kit was recorded. Click to choose a mic.".to_string(), |x| format!("{} Click to choose another.", x.about())));
                if let Some(Some(model)) = egui::Popup::from_toggle_button_response(&r).show(|ui| model_menu(ui, t, m.model)).map(|r| r.inner) {
                    out.push(Action::Run(mic_model_cmd(v, name, model)));
                }
                ui.add_space(6.0);
                if widgets::pill_small(ui, t, "Loop it").on_hover_text("Focus: this mic's drum loops alone, the same hits every time (COMPARE, at the top). Hold B for how it was, D for only the difference.").clicked() {
                    let own = st.part >= 4 || v.cmp.faint(i).is_some();
                    st.auto = Some((st.part, own));
                    out.push(Action::Run(Command::KitFocus { track: Some(v.track.name.clone()), part: None, mic: Some(name.clone()), on: true, solo: Some(own) }));
                }
            });
            match kind {
                MicKind::Close => {
                    let cm = MicMix::metres(kind, m.distance) * 100.0;
                    if let Some(nv) = knob(ui, t, "Distance", m.distance, -1.0, 1.0, 0.0, &format!("{cm:.0} cm"), col) {
                        out.push(place_cmd(v, name, Some(settle(nv)), None, None));
                    }
                    let aim = if m.position == 0.0 { "kit's own".to_string() } else { format!("{:.0}% {}", m.position.abs() * 100.0, if m.position < 0.0 { "middle" } else { "edge" }) };
                    if let Some(nv) = knob(ui, t, "Aim", m.position, -1.0, 1.0, 0.0, &aim, col) {
                        out.push(place_cmd(v, name, None, Some(settle(nv)), None));
                    }
                }
                MicKind::Overhead => {
                    if let Some(nv) = knob(ui, t, "Height", m.distance, -1.0, 1.0, 0.0, &format!("{:.1} m", MicMix::metres(kind, m.distance)), col) {
                        let h = settle(nv);
                        for (k, n) in v.mics.iter().enumerate().take(KIT_MICS) {
                            if MicKind::of(n) == MicKind::Overhead && mix.mics[k].distance != h {
                                out.push(place_cmd(v, n, Some(h), None, None));
                            }
                        }
                    }
                }
                MicKind::Room => {
                    if let Some(nv) = knob(ui, t, "Room back", mix.bus.room_m, 0.0, 12.0, 0.0, &format!("{:.1} m", mix.bus.room_m), col) {
                        out.push(bus_cmd(v, Some(nv), None, None));
                    }
                }
            }
            // The curve: the model and the place together, over the kit's own (the flat line).
            let (rect, _) = ui.allocate_exact_size(Vec2::new((ui.available_width() - 250.0).clamp(220.0, 460.0), 118.0), Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, CornerRadius::same(8), t.bg);
            p.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, t.line), egui::StrokeKind::Inside);
            const RANGE: f32 = 18.0;
            let (lo, hi) = (40f32.ln(), 16_000f32.ln());
            let x_of = |hz: f32| rect.left() + 6.0 + (hz.ln() - lo) / (hi - lo) * (rect.width() - 12.0);
            let y_of = |db: f32| rect.center().y - 4.0 - db.clamp(-RANGE, RANGE) / RANGE * (rect.height() / 2.0 - 14.0);
            for (hz, text) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
                p.line_segment([Pos2::new(x_of(hz), rect.top() + 6.0), Pos2::new(x_of(hz), rect.bottom() - 16.0)], Stroke::new(1.0, t.line));
                p.text(Pos2::new(x_of(hz), rect.bottom() - 9.0), Align2::CENTER_CENTER, text, fonts::mono(9.0), t.dim);
            }
            p.line_segment([Pos2::new(rect.left() + 6.0, y_of(0.0)), Pos2::new(rect.right() - 6.0, y_of(0.0))], Stroke::new(1.5, t.dim));
            p.text(Pos2::new(rect.left() + 10.0, y_of(0.0) - 8.0), Align2::LEFT_CENTER, "kit's own", fonts::mono(9.0), t.dim);
            let hz: Vec<f32> = (0..96).map(|k| (lo + (hi - lo) * k as f32 / 95.0).exp()).collect();
            let distance = if kind == MicKind::Room { mix.bus.room_m / 12.0 } else { m.distance };
            let curve = aquafire_studio_plugins::drummix::mic_response(name, mix.mic_values()[i][4] as usize, distance, m.position, &hz);
            let flat = curve.iter().all(|d| d.abs() < 0.05);
            if !flat {
                let pts: Vec<Pos2> = hz.iter().zip(&curve).map(|(f, d)| Pos2::new(x_of(*f), y_of(*d))).collect();
                p.add(egui::Shape::line(pts, Stroke::new(2.0, col)));
            }
            p.text(Pos2::new(rect.right() - 10.0, rect.top() + 12.0), Align2::RIGHT_CENTER, format!("±{RANGE:.0} dB"), fonts::mono(9.0), t.dim);
            ui.vertical(|ui| {
                ui.add_space(8.0);
                let place = match kind {
                    MicKind::Room if mix.bus.room_m > 0.0 => format!("{:.1} m back", mix.bus.room_m),
                    _ => m.place_text(kind),
                };
                let does = words(name, mix, &m);
                let line = match (place.is_empty(), does.is_empty()) {
                    (true, _) => "Where the kit has it.".to_string(),
                    (false, true) => place,
                    (false, false) => format!("{place}: {does}"),
                };
                ui.label(RichText::new(line).font(fonts::ui(14.0)).color(t.bright));
                dim(ui, t, match kind {
                    MicKind::Close => "Nearer is fatter with more hit; further is thinner and softer. The middle of the head is thud and stick; the edge rings.",
                    MicKind::Overhead => "Low is bright, dry cymbals; high is the whole kit, softer. The width is in WHOLE KIT.",
                    MicKind::Room => "Further back is later, darker, softer and quieter. The room's size is in WHOLE KIT.",
                });
                dim(ui, t, "A model over the kit's recording (tone, attack, level, delay), not a new recording.");
            });
        });
    });
}

/// Every difference from the kit as recorded, in words: hold one to hear the kit without it,
/// × to put it back.
fn changes(ui: &mut Ui, v: &View, mix: &KitMix, out: &mut Vec<Action>, want: &mut Option<String>) {
    let t = v.t;
    let list = mix.changes(v.mics);
    panel(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "What changed", false);
            if list.is_empty() {
                dim(ui, t, "nothing: this is the kit as it was recorded");
            } else {
                dim(ui, t, &format!("{} from the kit as recorded", if list.len() == 1 { "1 difference".to_string() } else { format!("{} differences", list.len()) }));
            }
        });
        if widgets::folded(ui) {
            return;
        }
        if !list.is_empty() {
            dim(ui, t, "Hold Hear without to take just that one out · × puts it back.");
        }
        if list.is_empty() {
            return;
        }
        let half = list.len().div_ceil(2);
        ui.columns(2, |cols| {
            for (k, c) in list.iter().enumerate() {
                let ui = &mut cols[if k < half { 0 } else { 1 }];
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if widgets::pill_small(ui, t, "×").on_hover_text(format!("{}: back as the kit has it", c.what)).clicked() {
                        out.push(Action::Run(Command::ResetKitMix { track: v.track.name.clone(), part: None, change: Some(c.key.clone()) }));
                    }
                    let held = v.without == Some(c.key.as_str());
                    let r = widgets::pill_small(ui, t, "Hear without").on_hover_text("Hold: the kit plays with only this change taken out. Let go and it is back.");
                    if r.is_pointer_button_down_on() {
                        *want = Some(c.key.clone());
                    }
                    ui.label(RichText::new(&c.what).font(fonts::semi(13.0)).color(if held { t.orange } else { t.bright }));
                    let faint = c.key.strip_prefix("mic:").and_then(|n| v.mics.iter().position(|m| m == n)).is_some_and(|k| v.cmp.faint(k).is_some());
                    let shown = if faint { format!("{} · barely heard", c.text) } else { c.text.clone() };
                    ui.add(egui::Label::new(RichText::new(if held { "taken out while you hold" } else { shown.as_str() }).font(fonts::ui(13.0)).color(if held { t.orange } else { t.text })).truncate());
                });
            }
        });
    });
}

fn mic_model_cmd(v: &View, mic: &str, model: Option<MicModel>) -> Command {
    Command::SetKitMic { track: v.track.name.clone(), mic: mic.to_string(), level: None, mute: None, solo: None, flip: None, pan: None, model: Some(model.map_or("kit", |m| m.id()).to_string()), distance: None, position: None }
}

/// Fader position (0 bottom … 1 top) for a level: +12 dB at the top, 0 dB three quarters up,
/// −24 a quarter up, −60 at the bottom.
fn fader_pos(db: f32) -> f32 {
    if db >= -24.0 { 0.25 + (db + 24.0) / 36.0 * 0.75 } else { (db + 60.0) / 36.0 * 0.25 }.clamp(0.0, 1.0)
}

fn fader_db(pos: f32) -> f32 {
    let pos = pos.clamp(0.0, 1.0);
    if pos >= 0.25 { -24.0 + (pos - 0.25) / 0.75 * 36.0 } else { -60.0 + pos / 0.25 * 36.0 }
}

/// A fader per microphone, in kit order: kick, snare, toms, hat, ride, overheads, room.
fn mics(ui: &mut Ui, st: &mut State, v: &View, mix: &KitMix, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "Microphones", true);
            dim(ui, t, "a fader per mic, on top of the kit's own balance");
        });
        if widgets::folded(ui) {
            return;
        }
        dim(ui, t, "The button under each name is the mic it sounds like · ø flips polarity · M mute · S solo · the bar under them is left to right");
        let mut order: Vec<(u8, String, usize)> = v.mics.iter().enumerate().take(aquafire_studio_model::KIT_MICS).map(|(i, n)| { let (l, o) = mic_label(n); (o, l, i) }).collect();
        order.sort();
        if order.is_empty() {
            dim(ui, t, "This kit names no microphone channels.");
            return;
        }
        const SH: f32 = 308.0;
        let gap = 4.0;
        let w = ((ui.available_width() - gap * (order.len() as f32 - 1.0)) / order.len() as f32).clamp(44.0, 78.0).floor();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), SH), Sense::hover());
        let p = ui.painter().clone();
        let solo_any = mix.mics.iter().any(|m| m.solo);
        for (k, (_, label, i)) in order.iter().enumerate() {
            let i = *i;
            let name = &v.mics[i];
            let m: MicMix = mix.mics[i];
            let part = aquafire_studio_plugins::drummix::mic_part(name);
            let col = part_color(t, part);
            let picked = st.part == part;
            let r = Rect::from_min_size(Pos2::new(rect.left() + k as f32 * (w + gap), rect.top()), Vec2::new(w, SH));
            p.rect_filled(r, CornerRadius::same(8), if picked { t.raised } else { t.bg });
            p.rect_filled(Rect::from_min_size(r.min, Vec2::new(w, 4.0)), CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, if picked { col } else { col.gamma_multiply(0.45) });
            let faint = v.cmp.faint(i).is_some();
            p.text(Pos2::new(r.center().x, r.top() + 20.0), Align2::CENTER_CENTER, label, fonts::semi(11.0), if faint { t.dim } else if picked { t.bright } else { t.text });
            let set = |level: Option<f32>, mute: Option<bool>, solo: Option<bool>, flip: Option<bool>| Action::Run(Command::SetKitMic { track: v.track.name.clone(), mic: name.clone(), level, mute, solo, flip, pan: None, model: None, distance: None, position: None });

            // The mic it sounds like.
            let mb = Rect::from_min_size(Pos2::new(r.left() + 4.0, r.top() + 32.0), Vec2::new(w - 8.0, 20.0));
            let mr = ui.interact(mb, ui.scope_id().with(("kit_mic_model", i)), Sense::click());
            p.rect_filled(mb, CornerRadius::same(4), if mr.hovered() { t.raised.gamma_multiply(1.4) } else { t.raised });
            p.rect_stroke(mb, CornerRadius::same(4), Stroke::new(1.0, if m.model.is_some() { col.gamma_multiply(0.8) } else { t.line }), egui::StrokeKind::Inside);
            p.text(mb.center(), Align2::CENTER_CENTER, m.model.map_or("kit's own", |x| x.short()), fonts::mono(10.0), if m.model.is_some() { t.bright } else { t.dim });
            let mr = mr.on_hover_text(m.model.map_or("Sounds like the kit's own mic: click to choose another".to_string(), |x| format!("Sounds like a {}: {} Click to choose another.", x.name(), x.about())));
            if mr.clicked() {
                st.part = part;
                st.mic = Some(i);
            }
            if m != MicMix::default() {
                p.circle_filled(Pos2::new(r.right() - 9.0, r.top() + 13.0), 3.5, t.orange);
            }
            if let Some(Some(model)) = egui::Popup::from_toggle_button_response(&mr).show(|ui| model_menu(ui, t, m.model)).map(|r| r.inner) {
                out.push(Action::Run(mic_model_cmd(v, name, model)));
            }

            // The fader.
            let track = Rect::from_min_max(Pos2::new(r.center().x - 14.0, r.top() + 62.0), Pos2::new(r.center().x + 14.0, r.top() + 202.0));
            let resp = ui.interact(track, ui.scope_id().with(("kit_fader", i)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeVertical);
            let mut level = m.level;
            if resp.dragged() {
                let fine = ui.input(|i| i.modifiers.shift);
                let pos = fader_pos(m.level) - resp.drag_delta().y / track.height() * if fine { 0.15 } else { 1.0 };
                level = (fader_db(pos) * 10.0).round() / 10.0;
            }
            if resp.double_clicked() {
                level = 0.0;
            }
            if resp.clicked() || resp.drag_started() {
                st.part = part;
                st.mic = Some(i);
            }
            if level != m.level {
                out.push(set(Some(level), None, None, None));
            }
            let silent = m.mute || (solo_any && !m.solo);
            let groove = Rect::from_center_size(track.center(), Vec2::new(4.0, track.height()));
            p.rect_filled(groove, CornerRadius::same(2), t.line);
            let zero = track.bottom() - fader_pos(0.0) * track.height();
            p.line_segment([Pos2::new(track.left() + 2.0, zero), Pos2::new(track.right() - 2.0, zero)], Stroke::new(1.0, t.dim));
            let y = track.bottom() - fader_pos(level) * track.height();
            let fill = Rect::from_min_max(Pos2::new(groove.left(), y), groove.max);
            p.rect_filled(fill, CornerRadius::same(2), if silent { t.dim } else { col });
            let hot = resp.hovered() || resp.dragged();
            let cap = Rect::from_center_size(Pos2::new(track.center().x, y), Vec2::new(26.0, 12.0));
            p.rect_filled(cap, CornerRadius::same(3), if hot { t.bright } else { t.text });
            p.line_segment([cap.left_center() + Vec2::new(4.0, 0.0), cap.right_center() - Vec2::new(4.0, 0.0)], Stroke::new(1.0, t.bg));
            resp.on_hover_text(format!("{name}: drag · Shift for fine steps · double-click for the kit's own level"));
            let text = if level <= -59.9 { "off".to_string() } else { db(level) };
            p.text(Pos2::new(r.center().x, r.top() + 218.0), Align2::CENTER_CENTER, text, fonts::mono(11.0), if level == 0.0 { t.dim } else { t.bright });

            // ø M S.
            let bw = ((w - 8.0 - 4.0) / 3.0).floor();
            let buttons: [(&str, bool, Color32, &str); 3] = [("ø", m.flip, t.cyan, "Flip this mic's polarity"), ("M", m.mute, t.rec, "Mute this mic"), ("S", m.solo, t.orange, "Hear only the soloed mics")];
            for (j, (text, on, on_col, tip)) in buttons.into_iter().enumerate() {
                let b = Rect::from_min_size(Pos2::new(r.left() + 4.0 + j as f32 * (bw + 2.0), r.top() + 236.0), Vec2::new(bw, 26.0));
                let br = ui.interact(b, ui.scope_id().with(("kit_mic_btn", i, j)), Sense::click());
                p.rect_filled(b, CornerRadius::same(5), if on { on_col } else if br.hovered() { t.raised.gamma_multiply(1.4) } else { t.raised });
                p.rect_stroke(b, CornerRadius::same(5), Stroke::new(1.0, if on { on_col } else { t.line }), egui::StrokeKind::Inside);
                p.text(b.center(), Align2::CENTER_CENTER, text, fonts::semi(11.0), if on { t.bg } else { t.text });
                if br.clicked() {
                    out.push(match j {
                        0 => set(None, None, None, Some(!m.flip)),
                        1 => set(None, Some(!m.mute), None, None),
                        _ => set(None, None, Some(!m.solo), None),
                    });
                }
                br.on_hover_text(tip);
            }

            // Pan: a bar from left to right with a mark; the kit's own place is a faint tick.
            let own = aquafire_studio_plugins::kit::channel_pan(name) * if aquafire_studio_plugins::drummix::mic_part(name) == 4 { mix.bus.width.clamp(0.0, 1.0) } else { 1.0 };
            let pan = m.pan.unwrap_or(own);
            let bar = Rect::from_min_size(Pos2::new(r.left() + 6.0, r.top() + 296.0), Vec2::new(w - 12.0, 14.0));
            let pr = ui.interact(bar, ui.scope_id().with(("kit_pan", i)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            let x_of = |p: f32| bar.left() + 3.0 + (p + 1.0) / 2.0 * (bar.width() - 6.0);
            p.rect_filled(Rect::from_center_size(bar.center(), Vec2::new(bar.width(), 4.0)), CornerRadius::same(2), t.line);
            p.line_segment([Pos2::new(x_of(own), bar.top() + 2.0), Pos2::new(x_of(own), bar.bottom() - 2.0)], Stroke::new(1.0, t.dim));
            p.rect_filled(Rect::from_center_size(Pos2::new(x_of(pan), bar.center().y), Vec2::new(6.0, 14.0)), CornerRadius::same(2), if m.pan.is_some() { col } else if pr.hovered() { t.bright } else { t.text });
            let send = |pan: f32| Action::Run(Command::SetKitMic { track: v.track.name.clone(), mic: name.clone(), level: None, mute: None, solo: None, flip: None, pan: Some(pan), model: None, distance: None, position: None });
            if pr.double_clicked() {
                out.push(send(2.0));
            } else if pr.dragged() && pr.drag_delta().x != 0.0 {
                let fine = ui.input(|i| i.modifiers.shift);
                let nv = (pan + pr.drag_delta().x / (bar.width() - 6.0) * if fine { 0.4 } else { 2.0 }).clamp(-1.0, 1.0);
                out.push(send((nv * 100.0).round() / 100.0));
            }
            let side = if pan.abs() < 0.005 { "C".to_string() } else { format!("{}{:.0}", if pan < 0.0 { "L" } else { "R" }, pan.abs() * 100.0) };
            p.text(Pos2::new(r.center().x, r.top() + 296.0), Align2::CENTER_CENTER, side, fonts::mono(10.0), if m.pan.is_some() { t.bright } else { t.dim });
            pr.on_hover_text("Where this mic sits, left to right: drag · Shift for fine steps · double-click for the kit's own place");
        }
    });
}

/// The picked drum: level and EQ, then its shape.
fn drum(ui: &mut Ui, st: &mut State, v: &View, mix: &KitMix, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "Drum", true);
            dim(ui, t, &format!("{} · level, EQ and shape", KIT_PARTS[st.part]));
        });
        if widgets::folded(ui) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (i, part) in KIT_PARTS.iter().enumerate() {
                let changed = mix.parts[i] != Default::default() || mix.shape[i] != Default::default();
                let label = if changed { format!("{part} •") } else { part.to_string() };
                if toggle_chip(ui, t, &label, st.part == i) {
                    st.part = i;
                }
            }
            let i = st.part;
            if (mix.parts[i] != Default::default() || mix.shape[i] != Default::default()) && widgets::pill_small(ui, t, &format!("Reset {}", KIT_PARTS[i].to_lowercase())).clicked() {
                out.push(Action::Run(Command::ResetKitMix { track: v.track.name.clone(), part: Some(KIT_PARTS[i].to_lowercase()), change: None }));
            }
        });
        let i = st.part;
        let col = part_color(t, i);
        let part = KIT_PARTS[i].to_lowercase();
        let name = v.track.name.clone();
        let pm = mix.parts[i];
        let sh = mix.shape[i];
        dim(ui, t, PART_HELP[i]);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let eq = |level, low, mid, high| Action::Run(Command::SetDrumMix { track: name.clone(), part: part.clone(), level, low, mid, high });
            let [lo, mid, hi] = BAND_LABELS[i];
            if let Some(nv) = knob(ui, t, "Level", pm.level, -24.0, 12.0, 0.0, &db(pm.level), col) {
                out.push(eq(Some(nv), None, None, None));
            }
            if let Some(nv) = knob(ui, t, lo, pm.low, -12.0, 12.0, 0.0, &db(pm.low), col) {
                out.push(eq(None, Some(nv), None, None));
            }
            if let Some(nv) = knob(ui, t, mid, pm.mid, -12.0, 12.0, 0.0, &db(pm.mid), col) {
                out.push(eq(None, None, Some(nv), None));
            }
            if let Some(nv) = knob(ui, t, hi, pm.high, -12.0, 12.0, 0.0, &db(pm.high), col) {
                out.push(eq(None, None, None, Some(nv)));
            }
            let (sep, _) = ui.allocate_exact_size(Vec2::new(9.0, 100.0), Sense::hover());
            ui.painter().line_segment([sep.center_top(), sep.center_bottom()], Stroke::new(1.0, t.line));
            let shape = |attack, sustain, ring_hz, ring_db, send| Action::Run(Command::SetDrumShape { track: name.clone(), part: part.clone(), attack, sustain, ring_hz, ring_db, send, gate: None, squeeze: None });
            if let Some(nv) = knob(ui, t, "Attack", sh.attack, -12.0, 12.0, 0.0, &db(sh.attack), col) {
                out.push(shape(Some(nv), None, None, None, None));
            }
            if let Some(nv) = knob(ui, t, "Sustain", sh.sustain, -12.0, 12.0, 0.0, &db(sh.sustain), col) {
                out.push(shape(None, Some(nv), None, None, None));
            }
            let hz = sh.ring_hz.clamp(60.0, 12_000.0);
            let text = if hz >= 1000.0 { format!("{:.1} kHz", hz / 1000.0) } else { format!("{hz:.0} Hz") };
            if let Some(nv) = knob(ui, t, "Ring at", hz.log2(), 60f32.log2(), 12_000f32.log2(), 400f32.log2(), &text, col) {
                out.push(shape(None, None, Some(2f32.powf(nv)), None, None));
            }
            if let Some(nv) = knob(ui, t, "Ring", sh.ring_db, -24.0, 12.0, 0.0, &db(sh.ring_db), col) {
                out.push(shape(None, None, None, Some(nv), None));
            }
            if let Some(nv) = knob(ui, t, "To reverb", sh.send, -24.0, 12.0, 0.0, &db(sh.send), col) {
                out.push(shape(None, None, None, None, Some(nv)));
            }
            let gate_text = if sh.gate <= 0.0 { "off".to_string() } else { format!("{:.0}%", sh.gate * 100.0) };
            if let Some(nv) = knob(ui, t, "Gate", sh.gate, 0.0, 1.0, 0.0, &gate_text, col) {
                out.push(Action::Run(Command::SetDrumShape { track: name.clone(), part: part.clone(), attack: None, sustain: None, ring_hz: None, ring_db: None, send: None, gate: Some(nv), squeeze: None }));
            }
            let sq_text = if sh.squeeze <= 0.0 { "off".to_string() } else { format!("{:.0}%", sh.squeeze * 100.0) };
            if let Some(nv) = knob(ui, t, "Compress", sh.squeeze, 0.0, 1.0, 0.0, &sq_text, col) {
                out.push(Action::Run(Command::SetDrumShape { track: name.clone(), part: part.clone(), attack: None, sustain: None, ring_hz: None, ring_db: None, send: None, gate: None, squeeze: Some(nv) }));
            }
        });
        dim(ui, t, "Attack is the front of each hit (up: more crack), Sustain the ring after it (down: tight and dry). Ring is a narrow band: find a ringing overtone with Ring at, then cut it. Compress is a compressor on this drum alone: its hits come out more even and fuller, at about the same level. Gate shuts the drum's mics between its own hits, so the other drums stay out of them.");
    });
}

/// The whole kit after the mics are mixed.
fn bus(ui: &mut Ui, v: &View, mix: &KitMix, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "Whole kit", true);
            dim(ui, t, "after the mics are mixed: drive, smash, the room");
        });
        if widgets::folded(ui) {
            return;
        }
        let b = mix.bus;
        let name = v.track.name.clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let set = |drive, smash, room_m, width| Action::Run(Command::SetKitBus { track: name.clone(), drive, smash, room_m, width, room_size: None });
            if let Some(nv) = knob(ui, t, "Drive", b.drive, -12.0, 6.0, 0.0, &db(b.drive), t.accent) {
                out.push(set(Some(nv), None, None, None));
            }
            if let Some(nv) = knob(ui, t, "Smash", b.smash, -24.0, 12.0, 0.0, &db(b.smash), t.accent) {
                out.push(set(None, Some(nv), None, None));
            }
            if let Some(nv) = knob(ui, t, "Room back", b.room_m, 0.0, 12.0, 0.0, &format!("{:.1} m", b.room_m), t.ok) {
                out.push(set(None, None, Some(nv), None));
            }
            if let Some(nv) = knob(ui, t, "OH width", b.width, 0.0, 1.0, 1.0, &format!("{:.0}%", b.width * 100.0), t.accent) {
                out.push(set(None, None, None, Some(nv)));
            }
            ui.vertical(|ui| {
                ui.add_space(6.0);
                dim(ui, t, "Drive: the saturation that makes the kit dense. Down lets each hit's peak through.");
                dim(ui, t, "Smash: the crushed copy of the kit blended in underneath, for weight.");
                dim(ui, t, "Room back: the room mics further away: later, darker, softer and quieter.");
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            caps(ui, "ROOM", t.dim);
            for r in RoomSize::ALL {
                if toggle_chip(ui, t, r.name(), b.room_size == r) && b.room_size != r {
                    out.push(bus_cmd(v, None, None, Some(r)));
                }
            }
            dim(ui, t, "The room around the room mics: reflections and a tail on them; larger is longer. Turn the Room part up to hear more of it.");
        });
        dim(ui, t, "The live kit plays a change at once; the song's part renders again a moment after you let go.");
    });
}

/// The kit's reverb.
fn reverb(ui: &mut Ui, v: &View, mix: &KitMix, out: &mut Vec<Action>) {
    let t = v.t;
    panel(ui, t, |ui| {
        ui.horizontal(|ui| {
            widgets::card_fold(ui, t, "Reverb", true);
            let r = mix.reverb;
            dim(ui, t, &if r.amount > 0.0 { format!("{} · {:.0}%", r.kind.label(), r.amount * 100.0) } else { "off".to_string() });
        });
        if widgets::folded(ui) {
            return;
        }
        let mut cmds = Vec::new();
        crate::drums::reverb_ui(ui, t, t.accent, &v.track.name, &mix.reverb, &mut cmds);
        out.extend(cmds.into_iter().map(Action::Run));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faders_map_both_ways() {
        for d in [-60.0, -40.0, -24.0, -6.0, 0.0, 12.0] {
            assert!((fader_db(fader_pos(d)) - d).abs() < 1e-3, "{d}");
        }
        assert!((fader_pos(0.0) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn crocellkit_pieces_and_mics_find_their_places() {
        assert_eq!(spot_of("KDrumL"), Some(0));
        assert_eq!(spot_of("SnareRest"), Some(1));
        assert_eq!(spot_of("FTom2"), Some(5));
        assert_eq!(spot_of("Tom1"), Some(2));
        assert_eq!(spot_of("HihatPedal"), Some(6));
        assert_eq!(spot_of("RideRBell"), Some(7));
        assert_eq!(spot_of("CrashL"), Some(8));
        assert_eq!(spot_of("CrashRXtra"), Some(9));
        assert_eq!(spot_of("ChinaR"), Some(11));
        assert_eq!(spot_of("SplashL"), Some(12));
        assert_eq!(mic_label("KDrumInside"), ("Kick in".to_string(), 0));
        assert_eq!(mic_label("KDrumDirect"), ("Kick dir".to_string(), 1));
        assert_eq!(mic_label("SnareDirect"), ("Snare dir".to_string(), 3));
        assert_eq!(mic_label("SnareBottom"), ("Snare btm".to_string(), 3));
        assert_eq!(mic_label("FTom2"), ("Floor 2".to_string(), 5));
        assert_eq!(mic_label("OHCenter"), ("OH C".to_string(), 8));
        assert_eq!(mic_label("AmbLeft"), ("Room L".to_string(), 9));
    }
}

#[cfg(test)]
mod feet_tests {
    use super::Feet;

    /// Plays kicks at the given times and returns the foot each landed on.
    fn feet(times: &[f64]) -> Vec<usize> {
        let mut f = Feet::default();
        let mut out = Vec::new();
        let (mut now, mut next) = (0.0f64, 0);
        let mut last: Option<f64> = None;
        while next < times.len() || now < times[times.len() - 1] + 0.1 {
            if next < times.len() && times[next] <= now {
                last = Some(times[next]);
                next += 1;
                let lit = (1.0 - (now - last.unwrap()) / 0.25).max(0.0) as f32;
                f.step(lit, now);
                out.push(f.last);
            } else {
                let lit = last.map_or(0.0, |t| (1.0 - (now - t) / 0.25).max(0.0) as f32);
                f.step(lit, now);
            }
            now += 1.0 / 60.0;
        }
        out
    }

    #[test]
    fn slow_kicks_stay_on_the_main_foot() {
        assert_eq!(feet(&[0.0, 0.5, 1.0, 1.5]), [1, 1, 1, 1]);
    }

    #[test]
    fn a_fast_run_alternates_from_the_main_foot() {
        assert_eq!(feet(&[0.0, 0.1, 0.2, 0.3, 0.4, 1.0, 1.1]), [1, 0, 1, 0, 1, 1, 0]);
    }
}
