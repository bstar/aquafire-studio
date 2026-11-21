//! Colour tokens (docs/design/BASELINE.md › Themes) and where they come from.
//!
//! Every colour in the UI is one of 14 tokens. The bundled palettes match the mockups exactly;
//! "System" follows the live Omarchy theme by reading
//! `~/.local/state/omarchy/current/theme/colors.toml`, re-read when it changes.

use eframe::egui::Color32;
use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub bg: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub line: Color32,
    pub text: Color32,
    pub bright: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub rec: Color32,
    pub ok: Color32,
    pub blue: Color32,
    pub mag: Color32,
    pub cyan: Color32,
    pub orange: Color32,
}

fn hex(s: &str) -> Color32 {
    let s = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(s.get(..6).unwrap_or("000000"), 16).unwrap_or(0);
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

#[allow(clippy::too_many_arguments)]
fn t(
    bg: &str,
    panel: &str,
    raised: &str,
    line: &str,
    text: &str,
    bright: &str,
    dim: &str,
    accent: &str,
    rec: &str,
    ok: &str,
    blue: &str,
    mag: &str,
    cyan: &str,
    orange: &str,
) -> Theme {
    Theme {
        bg: hex(bg),
        panel: hex(panel),
        raised: hex(raised),
        line: hex(line),
        text: hex(text),
        bright: hex(bright),
        dim: hex(dim),
        accent: hex(accent),
        rec: hex(rec),
        ok: hex(ok),
        blue: hex(blue),
        mag: hex(mag),
        cyan: hex(cyan),
        orange: hex(orange),
    }
}

/// The bundled palettes, in the order the theme menu lists them.
pub const NAMES: [&str; 6] = [
    "Kanagawa",
    "Gruvbox",
    "Tokyo Night",
    "Catppuccin",
    "Nord",
    "Everforest",
];

pub fn bundled(name: &str) -> Option<Theme> {
    Some(match name {
        "Gruvbox" => t(
            "#282828", "#32302f", "#3c3836", "#504945", "#d4be98", "#ebdbb2", "#a89984", "#d8a657",
            "#ea6962", "#a9b665", "#7daea3", "#d3869b", "#89b482", "#e78a4e",
        ),
        "Tokyo Night" => t(
            "#1a1b26", "#1f2335", "#292e42", "#3b4261", "#a9b1d6", "#c0caf5", "#9aa5ce", "#7aa2f7",
            "#f7768e", "#9ece6a", "#7dcfff", "#bb9af7", "#73daca", "#ff9e64",
        ),
        "Kanagawa" => t(
            "#1f1f28", "#2a2a37", "#363646", "#54546d", "#dcd7ba", "#f2ecbc", "#a6a69c", "#e6c384",
            "#e46876", "#98bb6c", "#7e9cd8", "#957fb8", "#7aa89f", "#ffa066",
        ),
        "Catppuccin" => t(
            "#1e1e2e", "#181825", "#313244", "#45475a", "#cdd6f4", "#f5e0dc", "#a6adc8", "#cba6f7",
            "#f38ba8", "#a6e3a1", "#89b4fa", "#f5c2e7", "#94e2d5", "#fab387",
        ),
        "Nord" => t(
            "#2e3440", "#3b4252", "#434c5e", "#4c566a", "#d8dee9", "#eceff4", "#aab3c2", "#88c0d0",
            "#bf616a", "#a3be8c", "#81a1c1", "#b48ead", "#8fbcbb", "#d08770",
        ),
        "Everforest" => t(
            "#2d353b", "#343f44", "#3d484d", "#475258", "#d3c6aa", "#e9dfc4", "#9da9a0", "#a7c080",
            "#e67e80", "#83c092", "#7fbbb3", "#d699b6", "#83c092", "#e69875",
        ),
        _ => return None,
    })
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

pub fn omarchy_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".local/state/omarchy/current")
}

/// Name of the live Omarchy theme ("Gruvbox", "Tokyo Night"), if Omarchy is installed.
pub fn omarchy_name() -> Option<String> {
    let raw = std::fs::read_to_string(omarchy_dir().join("theme.name")).ok()?;
    Some(
        raw.trim()
            .split('-')
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// When the live theme last changed (for polling).
pub fn omarchy_stamp() -> Option<SystemTime> {
    let d = omarchy_dir();
    let a = std::fs::metadata(d.join("theme.name"))
        .and_then(|m| m.modified())
        .ok();
    let b = std::fs::metadata(d.join("theme/colors.toml"))
        .and_then(|m| m.modified())
        .ok();
    a.max(b)
}

/// The live Omarchy theme mapped onto the 14 tokens.
pub fn omarchy() -> Option<Theme> {
    let text = std::fs::read_to_string(omarchy_dir().join("theme/colors.toml")).ok()?;
    let get = |k: &str| -> Option<Color32> {
        text.lines().find_map(|l| {
            let (key, v) = l.split_once('=')?;
            (key.trim() == k).then(|| hex(v.trim().trim_matches('"')))
        })
    };
    let bg = get("background")?;
    let fg = get("foreground")?;
    let lighter = get("lighter_background").unwrap_or_else(|| mix(bg, fg, 0.12));
    let bright = [get("bright_foreground"), get("light_foreground")]
        .into_iter()
        .flatten()
        .fold(fg, |best, c| {
            if contrast(c, bg) > contrast(best, bg) {
                c
            } else {
                best
            }
        });
    // Dim text must keep 4.5:1 on the background.
    let mut dim = mix(fg, bg, 0.3);
    let mut k = 0.3;
    while contrast(dim, bg) < 4.5 && k > 0.0 {
        k -= 0.05;
        dim = mix(fg, bg, k);
    }
    let yellow = get("yellow").unwrap_or(fg);
    Some(Theme {
        bg,
        panel: mix(bg, lighter, 0.5),
        raised: lighter,
        line: get("selection").unwrap_or_else(|| mix(bg, fg, 0.25)),
        text: fg,
        bright,
        dim,
        accent: get("accent").unwrap_or(yellow),
        rec: get("red").unwrap_or(fg),
        ok: get("green").unwrap_or(fg),
        blue: get("blue").unwrap_or(fg),
        mag: get("magenta").unwrap_or(fg),
        cyan: get("cyan").unwrap_or(fg),
        orange: get("orange").unwrap_or(yellow),
    })
}

/// What the theme pill is set to.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    System,
    Named(String),
}

impl Choice {
    pub fn label(&self) -> String {
        match self {
            Choice::System => format!(
                "System ({})",
                omarchy_name().unwrap_or_else(|| "Kanagawa".into())
            ),
            Choice::Named(n) => n.clone(),
        }
    }
    pub fn resolve(&self) -> Theme {
        match self {
            Choice::System => omarchy().unwrap_or_else(|| bundled("Kanagawa").unwrap()),
            Choice::Named(n) => bundled(n).unwrap_or_else(|| bundled("Kanagawa").unwrap()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_dim_text_is_readable() {
        for n in NAMES {
            let t = bundled(n).unwrap();
            assert!(
                contrast(t.dim, t.bg) >= 4.5,
                "{n}: dim {:.2}",
                contrast(t.dim, t.bg)
            );
            assert!(contrast(t.text, t.bg) >= 7.0, "{n}: text");
        }
    }
}
