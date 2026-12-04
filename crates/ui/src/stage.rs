//! The Kit view's stage as a live room seen from the front (BASELINE › Kit view › Stage): a
//! photograph of the room behind, the kit on the rug, and each microphone as a cut-out on its
//! stand. Fixed, physical pictures: it looks the same in every theme. Only drawing lives here;
//! the Kit view does the clicks and drags.

use aquafire_studio_model::MicBody;
use eframe::egui::{self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, TextureHandle, Vec2, epaint::Mesh, epaint::Vertex};
use std::f32::consts::TAU;

/// The room picture's width over its height.
pub const ROOM_ASPECT: f32 = 1672.0 / 941.0;
/// Kit space: the kit picture is this many units wide and high. Every place on the stage (a
/// drum's head, a mic's home) is given in these units, from the picture's top left.
pub const KIT_W: f32 = 1400.0;
pub const KIT_H: f32 = 801.0;
/// The kit picture's width in its own pixels: the mic cut-outs are drawn at the same density.
const KIT_PX: f32 = 1658.0;

/// The stage's pictures. The files are much larger than the stage, and a picture drawn at a
/// fraction of its size by the GPU shimmers, so each is resampled here to the very size it is
/// drawn at (again whenever the stage changes size).
pub struct Art {
    /// As decoded: room, kit, then the mics in [`Sprite::ALL`] order.
    src: Vec<egui::ColorImage>,
    room: TextureHandle,
    kit: TextureHandle,
    mics: Vec<TextureHandle>,
    /// The sizes the textures were made for: the room's width and the kit's, in pixels.
    made: (usize, usize),
}

/// The mic size the mic textures are made for (see [`Placed::scale`]); the few drawn larger or
/// smaller are close enough for the GPU to scale cleanly.
const MIC_REL: f32 = 0.9;

/// A microphone cut-out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sprite {
    /// A large condenser in a shock mount, hanging from a tall boom stand.
    Overhead,
    /// A slim mic on a boom stand, pointing down.
    Boom,
    /// A dynamic lying level on a short boom stand.
    Low,
    /// A fat dynamic on a rim clamp.
    Clip,
    /// The big kick mic in its yoke.
    Kick,
    /// A large condenser in a shock mount on a low arm.
    Condenser,
}

/// A cut-out's measures in its own pixels: its size, where the capsule is, and the rows of bare
/// stand tube that stretch to reach the floor.
struct Cut {
    size: Vec2,
    head: Vec2,
    band: Option<(f32, f32)>,
}

impl Sprite {
    const ALL: [Sprite; 6] = [Sprite::Overhead, Sprite::Boom, Sprite::Low, Sprite::Clip, Sprite::Kick, Sprite::Condenser];

    /// The cut-out a mic body is drawn with when it stands close to a drum.
    pub fn of(body: MicBody) -> Sprite {
        match body {
            MicBody::Dynamic => Sprite::Low,
            MicBody::BigDynamic => Sprite::Clip,
            MicBody::Pencil => Sprite::Boom,
            MicBody::Kick => Sprite::Kick,
            MicBody::Large | MicBody::Ribbon => Sprite::Condenser,
        }
    }

    /// On a stand that goes down to the floor (and so behind the kit).
    pub fn stands(self) -> bool {
        self.cut().band.is_some()
    }

    fn cut(self) -> Cut {
        let (size, head, band) = match self {
            Sprite::Overhead => ((548.0, 978.0), (490.0, 222.0), Some((715.0, 795.0))),
            Sprite::Boom => ((349.0, 563.0), (322.0, 106.0), Some((400.0, 480.0))),
            Sprite::Low => ((299.0, 383.0), (280.0, 30.0), Some((235.0, 300.0))),
            Sprite::Clip => ((142.0, 232.0), (114.0, 104.0), None),
            Sprite::Kick => ((167.0, 353.0), (83.0, 60.0), None),
            Sprite::Condenser => ((220.0, 310.0), (56.0, 58.0), None),
        };
        Cut { size: size.into(), head: head.into(), band }
    }
}

/// An 8-bit RGB or RGBA PNG as a picture (one clear pixel if it does not decode).
pub(crate) fn picture(bytes: &[u8]) -> egui::ColorImage {
    let read = || {
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        let size = [info.width as usize, info.height as usize];
        match (info.color_type, info.bit_depth) {
            (png::ColorType::Rgba, png::BitDepth::Eight) => Some(egui::ColorImage::from_rgba_unmultiplied(size, &buf[..size[0] * size[1] * 4])),
            (png::ColorType::Rgb, png::BitDepth::Eight) => Some(egui::ColorImage::from_rgb(size, &buf[..size[0] * size[1] * 3])),
            _ => None,
        }
    };
    read().unwrap_or_else(|| egui::ColorImage::new([1, 1], vec![Color32::TRANSPARENT]))
}

/// `img` scaled down to `w` × `h` by averaging the area under each new pixel (as it is, if that
/// is not smaller).
pub(crate) fn shrink(img: &egui::ColorImage, w: usize, h: usize) -> egui::ColorImage {
    let [sw, sh] = img.size;
    let (w, h) = (w.max(1), h.max(1));
    if w >= sw || h >= sh {
        return img.clone();
    }
    // One direction at a time: `n` values of 4 channels each, `from` long to `to` long.
    let pass = |data: &[f32], lines: usize, from: usize, to: usize, across: bool| -> Vec<f32> {
        let mut out = vec![0.0f32; lines * to * 4];
        let k = from as f32 / to as f32;
        for line in 0..lines {
            for i in 0..to {
                let (a, b) = (i as f32 * k, (i + 1) as f32 * k);
                let mut sum = [0.0f32; 4];
                let mut j = a.floor() as usize;
                while (j as f32) < b && j < from {
                    let cover = (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0);
                    let at = if across { (line * from + j) * 4 } else { (j * lines + line) * 4 };
                    for c in 0..4 {
                        sum[c] += data[at + c] * cover;
                    }
                    j += 1;
                }
                let at = if across { (line * to + i) * 4 } else { (i * lines + line) * 4 };
                for c in 0..4 {
                    out[at + c] = sum[c] / k;
                }
            }
        }
        out
    };
    let data: Vec<f32> = img.pixels.iter().flat_map(|p| p.to_array()).map(f32::from).collect();
    let wide = pass(&data, sh, sw, w, true);
    let done = pass(&wide, w, sh, h, false);
    let px = done.chunks_exact(4).map(|c| Color32::from_rgba_premultiplied(c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, c[3].round() as u8)).collect();
    egui::ColorImage::new([w, h], px)
}

impl Art {
    pub fn new(ctx: &egui::Context) -> Art {
        let files: [&[u8]; 8] = [
            include_bytes!("../../../assets/kit/room.png"),
            include_bytes!("../../../assets/kit/kit.png"),
            include_bytes!("../../../assets/kit/mic-overhead.png"),
            include_bytes!("../../../assets/kit/mic-boom.png"),
            include_bytes!("../../../assets/kit/mic-low.png"),
            include_bytes!("../../../assets/kit/mic-clip.png"),
            include_bytes!("../../../assets/kit/mic-kick.png"),
            include_bytes!("../../../assets/kit/mic-condenser.png"),
        ];
        let blank = || ctx.load_texture("kit-blank", egui::ColorImage::new([1, 1], vec![Color32::TRANSPARENT]), egui::TextureOptions::LINEAR);
        Art { src: files.iter().map(|b| picture(b)).collect(), room: blank(), kit: blank(), mics: (0..6).map(|_| blank()).collect(), made: (0, 0) }
    }

    /// Makes the textures for a stage `room_w` points wide whose kit is `kit_w` points wide.
    pub fn fit(&mut self, ctx: &egui::Context, room_w: f32, kit_w: f32) {
        let ppp = ctx.pixels_per_point();
        let want = ((room_w * ppp).round() as usize, (kit_w * ppp).round() as usize);
        if want == self.made || want.0 == 0 || want.1 == 0 {
            return;
        }
        self.made = want;
        let o = egui::TextureOptions::LINEAR;
        let scaled = |img: &egui::ColorImage, w: usize| shrink(img, w, (w as f32 * img.size[1] as f32 / img.size[0] as f32).round() as usize);
        self.room.set(scaled(&self.src[0], want.0), o);
        self.kit.set(scaled(&self.src[1], want.1), o);
        for (tex, img) in self.mics.iter_mut().zip(&self.src[2..]) {
            let w = img.size[0] as f32 * MIC_REL * want.1 as f32 / KIT_PX;
            tex.set(scaled(img, w.round() as usize), o);
        }
    }

    fn mic(&self, s: Sprite) -> &TextureHandle {
        &self.mics[Sprite::ALL.iter().position(|x| *x == s).unwrap_or(0)]
    }
}

pub fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The room, filling `rect`: as wide as it, its floor on the bottom edge.
pub fn room(p: &Painter, art: &Art, rect: Rect) {
    let h = rect.width() / ROOM_ASPECT;
    let cut = ((h - rect.height()) / h).clamp(0.0, 0.9);
    p.image(art.room.id(), rect, Rect::from_min_max(Pos2::new(0.0, cut), Pos2::new(1.0, 1.0)), Color32::WHITE);
}

/// A tape label at the stage's right edge at height `y`, with a short dashed line: how far back
/// a room mic stands there.
pub fn mark(p: &Painter, rect: Rect, y: f32, text: &str) {
    let r = Rect::from_center_size(Pos2::new(rect.right() - 34.0, y), Vec2::new(42.0, 15.0));
    let mut x = r.left() - 46.0;
    while x < r.left() - 4.0 {
        p.line_segment([Pos2::new(x, y), Pos2::new(x + 3.0, y)], Stroke::new(1.5, rgb(0xe6c384).gamma_multiply(0.6)));
        x += 8.0;
    }
    p.rect_filled(r, CornerRadius::same(2), rgb(0xd9cfae).gamma_multiply(0.9));
    p.text(r.center(), egui::Align2::CENTER_CENTER, text, crate::fonts::mono_medium(10.0), rgb(0x3a3326));
}

/// The kit in `rect`, with the shadow it throws on the rug.
pub fn kit(p: &Painter, art: &Art, rect: Rect) {
    let u = rect.width() / KIT_W;
    for (x, w) in [(410.0, 260.0), (915.0, 270.0), (700.0, 690.0)] {
        for k in 0..6 {
            let grow = 1.0 + k as f32 * 0.07;
            p.add(Shape::ellipse_filled(rect.min + Vec2::new(x, 768.0) * u, Vec2::new(w * grow, 30.0 * grow) * u, Color32::from_black_alpha(26)));
        }
    }
    p.image(art.kit.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
}

/// A drumhead or cymbal that just played: a wash of light over it, `lit` 1 just hit … 0.
pub fn lit(p: &Painter, c: Pos2, r: Vec2, warm: bool, lit: f32) {
    if lit <= 0.0 {
        return;
    }
    let col = if warm { rgb(0xffe9b0) } else { Color32::WHITE };
    p.add(Shape::ellipse_filled(c, r, col.gamma_multiply(0.42 * lit)));
    p.add(Shape::ellipse_filled(c, r * 0.55, col.gamma_multiply(0.25 * lit)));
}

/// The outline of a picked piece (its part's colour, with a glow) or a hovered one (white).
pub fn outline(p: &Painter, c: Pos2, r: Vec2, picked: Option<Color32>, over: bool) {
    if let Some(col) = picked {
        for k in 0..4 {
            p.add(Shape::ellipse_stroke(c, r + Vec2::splat(1.0 + k as f32 * 2.0), Stroke::new(3.0, col.gamma_multiply(0.14))));
        }
        p.add(Shape::ellipse_stroke(c, r, Stroke::new(1.5, col.gamma_multiply(0.9))));
    }
    if over {
        p.add(Shape::ellipse_stroke(c, r, Stroke::new(1.5, Color32::from_white_alpha(150))));
    }
}

/// A label on a dark pill with a coloured edge.
pub fn tag(p: &Painter, at: Pos2, text: &str, edge: Color32, bright: bool) -> Rect {
    let g = p.layout_no_wrap(text.to_string(), crate::fonts::mono_medium(10.0), if bright { Color32::WHITE } else { rgb(0xe9e4d0) });
    let r = Rect::from_center_size(at, g.size() + Vec2::new(10.0, 5.0));
    p.rect_filled(r, CornerRadius::same(3), rgb(0x121216).gamma_multiply(0.86));
    p.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0, edge.gamma_multiply(if bright { 1.0 } else { 0.7 })), egui::StrokeKind::Inside);
    p.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
    r
}

/// How a mic cut-out is laid on the stage.
#[derive(Clone, Copy)]
pub struct Placed {
    pub sprite: Sprite,
    /// Where its capsule is.
    pub head: Pos2,
    /// Stage points per kit unit, times the mic's own size (1 = as large as the kit's picture).
    pub scale: f32,
    /// Mirrored: the stand to the right, the mic pointing left.
    pub flip: bool,
    /// Where its stand meets the floor, for a mic on a stand.
    pub floor: Option<f32>,
    /// White for a live mic; grey for a silent one, see-through for a faint one.
    pub tint: Color32,
}

impl Placed {
    /// A point of the cut-out (its own pixels) on the stage. Rows under the stretch band move
    /// down with the floor.
    fn pos(&self, cut: &Cut, x: f32, y: f32) -> Pos2 {
        let s = self.scale * KIT_W / KIT_PX;
        let side = if self.flip { -1.0 } else { 1.0 };
        let mut dy = (y - cut.head.y) * s;
        if let (Some((b0, b1)), Some(floor)) = (cut.band, self.floor) {
            // The band takes whatever length puts the foot on the floor (never under a quarter
            // of its own).
            let foot = (cut.size.y - b1) * s;
            let top = (b0 - cut.head.y) * s;
            let len = (floor - self.head.y - top - foot).max((b1 - b0) * s * 0.25);
            if y >= b1 {
                dy = top + len + (y - b1) * s;
            } else if y > b0 {
                dy = top + len * (y - b0) / (b1 - b0);
            }
        }
        Pos2::new(self.head.x + side * (x - cut.head.x) * s, self.head.y + dy)
    }

    /// The whole cut-out.
    pub fn whole(&self, art: &Art) -> Shape {
        let cut = self.sprite.cut();
        let mut m = Mesh::with_texture(art.mic(self.sprite).id());
        let mut rows = vec![0.0, cut.size.y];
        if let (Some((b0, b1)), Some(_)) = (cut.band, self.floor) {
            rows = vec![0.0, b0, b1, cut.size.y];
        }
        for y in &rows {
            for x in [0.0, cut.size.x] {
                m.vertices.push(Vertex { pos: self.pos(&cut, x, *y), uv: Pos2::new(x / cut.size.x, y / cut.size.y), color: self.tint });
            }
        }
        for k in 0..rows.len() as u32 - 1 {
            let i = k * 2;
            m.add_triangle(i, i + 1, i + 3);
            m.add_triangle(i, i + 3, i + 2);
        }
        Shape::mesh(m)
    }

    /// Only the mic itself and the first of its boom, fading out: drawn over the kit, so a mic
    /// whose stand is behind the drums still shows.
    pub fn top(&self, art: &Art) -> Shape {
        let cut = self.sprite.cut();
        let mut m = Mesh::with_texture(art.mic(self.sprite).id());
        const SEG: u32 = 24;
        let clear = Color32::TRANSPARENT;
        let vert = |d: Vec2, color: Color32| {
            let q = cut.head + d;
            Vertex { pos: self.pos(&cut, q.x, q.y), uv: Pos2::new(q.x / cut.size.x, q.y / cut.size.y), color }
        };
        m.vertices.push(vert(Vec2::ZERO, self.tint));
        for (r, col) in [(70.0, self.tint), (150.0, clear)] {
            for k in 0..SEG {
                let a = k as f32 / SEG as f32 * TAU;
                m.vertices.push(vert(Vec2::new(a.cos(), a.sin()) * r, col));
            }
        }
        for k in 0..SEG {
            let n = (k + 1) % SEG;
            m.add_triangle(0, 1 + k, 1 + n);
            m.add_triangle(1 + k, 1 + SEG + k, 1 + SEG + n);
            m.add_triangle(1 + k, 1 + SEG + n, 1 + n);
        }
        Shape::mesh(m)
    }

    /// Where its stand meets the floor, for the shadow there.
    pub fn foot(&self) -> Option<Pos2> {
        let cut = self.sprite.cut();
        let x = match self.sprite {
            Sprite::Overhead => 110.0,
            Sprite::Boom => 27.0,
            Sprite::Low => 108.0,
            _ => return None,
        };
        self.floor.map(|_| self.pos(&cut, x, cut.size.y))
    }
}

/// The shadow where a stand meets the floor.
pub fn foot_shadow(c: Pos2, r: f32) -> Shape {
    Shape::ellipse_filled(c, Vec2::new(r, r * 0.3), Color32::from_black_alpha(110))
}

/// A red slash across a muted mic.
pub fn muted(p: &Painter, c: Pos2, col: Color32) {
    p.line_segment([c + Vec2::new(-8.0, 8.0), c + Vec2::new(8.0, -8.0)], Stroke::new(2.5, col));
}
