//! M0 spike: can egui on wgpu draw the baseline's whole-song lane view (time running down the
//! screen, one column per stem) at 2160x3840 and stay smooth while the playhead moves?
//!
//! Usage: `spike-timeline STEMS_DIR [--seconds N]`
//! Loads every .wav in STEMS_DIR, builds a peak cache, opens a 1440x2560-point window at 150%
//! scale, animates the playhead and a slow zoom, then prints frame-time statistics and exits.

use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Sense, Stroke, Vec2};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Peaks per second kept in the cache (enough for the zoomed view: ~73 px per bar).
const PEAKS_PER_SEC: usize = 200;

struct Stem {
    name: String,
    color: Color32,
    peaks: Vec<f32>,
}

struct App {
    stems: Vec<Stem>,
    seconds: f64,
    started: Instant,
    run_for: Duration,
    frame_times: Vec<f64>,
    last: Option<Instant>,
}

fn load(dir: &PathBuf) -> (Vec<Stem>, f64) {
    // Kanagawa track colours from docs/design/BASELINE.md.
    let palette = [0xffa066u32, 0x7e9cd8, 0x957fb8, 0x7aa89f, 0x98bb6c, 0xf2ecbc, 0xa6a69c, 0xe6c384];
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).expect("stems dir").filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "wav")).collect();
    files.sort();
    let mut stems = Vec::new();
    let mut seconds = 0.0;
    for (i, f) in files.iter().enumerate() {
        let t = Instant::now();
        let mut r = hound::WavReader::open(f).expect("wav");
        let spec = r.spec();
        let ch = spec.channels as usize;
        let per = spec.sample_rate as usize / PEAKS_PER_SEC;
        let mut peaks = Vec::new();
        let (mut acc, mut n) = (0.0f32, 0usize);
        for s in r.samples::<i16>() {
            let v = (s.unwrap_or(0) as f32 / 32768.0).abs();
            acc = acc.max(v);
            n += 1;
            if n == per * ch {
                peaks.push(acc);
                acc = 0.0;
                n = 0;
            }
        }
        seconds = f64::max(seconds, peaks.len() as f64 / PEAKS_PER_SEC as f64);
        let c = palette[i % palette.len()];
        let name = f.file_stem().unwrap().to_string_lossy().trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ').to_string();
        println!("peak cache {name}: {} peaks in {:.0?}", peaks.len(), t.elapsed());
        stems.push(Stem { name, color: Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8), peaks });
    }
    (stems, seconds)
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        let now = Instant::now();
        if let Some(l) = self.last {
            self.frame_times.push((now - l).as_secs_f64() * 1000.0);
        }
        self.last = Some(now);
        let elapsed = self.started.elapsed();
        if elapsed > self.run_for {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let bg = Color32::from_rgb(0x1f, 0x1f, 0x28);
        let panel = Color32::from_rgb(0x2a, 0x2a, 0x37);
        let line = Color32::from_rgb(0x54, 0x54, 0x6d);
        let rec = Color32::from_rgb(0xe4, 0x68, 0x76);

        egui::Frame::new().fill(bg).show(root, |ui| {
            let full = ui.max_rect();
            let (resp, painter) = ui.allocate_painter(full.size(), Sense::hover());
            let area = resp.rect;
            // Header band (title bar + command bar + lane header) as in the baseline.
            let top = area.top() + 76.0 + 76.0 + 110.0;
            painter.rect_filled(Rect::from_min_max(area.min, Pos2::new(area.right(), area.top() + 152.0)), 0.0, panel);
            let lanes_rect = Rect::from_min_max(Pos2::new(area.left(), top), Pos2::new(area.left() + 948.0, area.bottom() - 36.0));

            // Slowly zoom between the whole song and a 60 s window, to exercise both scales.
            let t = elapsed.as_secs_f64();
            let zoom = 0.5 - 0.5 * (t * 0.6).cos();
            let span = self.seconds * (1.0 - zoom) + 60.0 * zoom;
            let play = (t * 20.0) % self.seconds;
            let start = (play - span / 2.0).clamp(0.0, self.seconds - span);
            let to_y = |s: f64| lanes_rect.top() + ((s - start) / span) as f32 * lanes_rect.height();

            let map_w = 260.0;
            let col_w = 86.0;
            let mut mesh = Mesh::default();
            for (i, stem) in self.stems.iter().enumerate() {
                let x0 = lanes_rect.left() + map_w + i as f32 * col_w + 4.0;
                let w = col_w - 8.0;
                let mid = x0 + w / 2.0;
                let px = lanes_rect.height().round() as usize;
                // One horizontal quad per pixel row: the max peak over the samples in that row.
                for row in 0..px {
                    let s0 = start + span * row as f64 / px as f64;
                    let s1 = start + span * (row + 1) as f64 / px as f64;
                    let i0 = (s0 * PEAKS_PER_SEC as f64) as usize;
                    let i1 = ((s1 * PEAKS_PER_SEC as f64) as usize).max(i0 + 1).min(stem.peaks.len());
                    let p = stem.peaks.get(i0..i1).map(|s| s.iter().cloned().fold(0.0f32, f32::max)).unwrap_or(0.0);
                    let half = (p.sqrt() * w / 2.0 * 0.9).max(0.5);
                    let y = lanes_rect.top() + row as f32;
                    mesh.add_colored_rect(Rect::from_min_max(Pos2::new(mid - half, y), Pos2::new(mid + half, y + 1.0)), stem.color.gamma_multiply(0.85));
                }
                painter.text(Pos2::new(mid, top - 60.0), egui::Align2::CENTER_CENTER, &stem.name, egui::FontId::proportional(12.0), Color32::from_rgb(0xf2, 0xec, 0xbc));
            }
            painter.add(egui::Shape::mesh(mesh));
            // Bar lines every 8 bars at 121 BPM.
            let bar = 240.0 / 121.0;
            let mut b = 0.0;
            while b < self.seconds {
                let y = to_y(0.115 + b * bar);
                if y >= lanes_rect.top() && y <= lanes_rect.bottom() {
                    painter.line_segment([Pos2::new(lanes_rect.left() + map_w, y), Pos2::new(lanes_rect.right(), y)], Stroke::new(1.0, line));
                }
                b += 8.0;
            }
            let py = to_y(play);
            painter.line_segment([Pos2::new(lanes_rect.left() + 8.0, py), Pos2::new(lanes_rect.right(), py)], Stroke::new(2.0, rec));
            painter.rect_filled(Rect::from_min_size(Pos2::new(area.left() + 948.0, top - 110.0), Vec2::new(area.width() - 948.0, area.height())), 0.0, panel);
            painter.text(Pos2::new(area.left() + 24.0, area.top() + 38.0), egui::Align2::LEFT_CENTER, "S T A R / F I R E   timeline spike", egui::FontId::proportional(18.0), Color32::from_rgb(0xf2, 0xec, 0xbc));
        });
        ctx.request_repaint();
    }

    fn on_exit(&mut self) {
        let mut ft = self.frame_times.clone();
        if ft.len() < 10 {
            println!("too few frames recorded");
            return;
        }
        ft.drain(..5); // skip startup
        let n = ft.len() as f64;
        let avg = ft.iter().sum::<f64>() / n;
        ft.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p99 = ft[((n * 0.99) as usize).min(ft.len() - 1)];
        let max = *ft.last().unwrap();
        println!("frames {}: avg {:.2} ms ({:.0} fps), p99 {:.2} ms, max {:.2} ms", ft.len(), avg, 1000.0 / avg, p99, max);
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(args.first().expect("usage: spike-timeline STEMS_DIR [--seconds N]"));
    let secs = args.iter().position(|a| a == "--seconds").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(8);
    let (stems, seconds) = load(&dir);
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Aquafire Studio timeline spike").with_inner_size([1440.0, 2560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "aquafire-studio-timeline-spike",
        opts,
        Box::new(move |cc| {
            cc.egui_ctx.set_zoom_factor(1.0);
            let ppp = cc.egui_ctx.pixels_per_point();
            println!("pixels per point from the compositor: {ppp}");
            Ok(Box::new(App { stems, seconds, started: Instant::now(), run_for: Duration::from_secs(secs), frame_times: Vec::new(), last: None }))
        }),
    )
}
