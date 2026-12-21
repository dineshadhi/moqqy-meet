//! Pictures in the terminal: real pixels through a graphics protocol
//! (Kitty, iTerm2, Sixel) where the terminal has one, else two coloured
//! half-blocks per character cell.

use fast_image_resize::images::{Image as Plane, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, RgbImage};
use moqqy_meet_media::image::{Rgb, I420};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::Color;
use ratatui::Frame;
use ratatui_image::picker::{Capability, Picker, ProtocolType};
use ratatui_image::protocol::kitty::Kitty;
use ratatui_image::protocol::Protocol;
use ratatui_image::{Image, Resize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How pictures are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Half-blocks, in any terminal.
    Blocks,
    /// The terminal's graphics protocol.
    Pixels,
}

pub struct Video {
    pub mode: Mode,
    picker: Option<Picker>,
    truecolor: bool,
    /// Per tile: the picture last turned into a protocol, and when. The
    /// picture itself is kept, not its address: a freed picture's address
    /// can come back for the next one, which then looked unchanged.
    cache: HashMap<String, (Arc<I420>, Rect, Instant, Protocol)>,
    /// How long the last picture took to scale and encode for the terminal.
    cost: Duration,
    resizer: Resizer,
    /// Per tile, the Kitty image it draws into. Each new picture replaces
    /// that image in place, so the cells on screen never change and the
    /// terminal has no moment with nothing to show. A new image for every
    /// picture made the tile blink, and left every old picture in the
    /// terminal's memory.
    kitty_ids: HashMap<String, u32>,
    next_kitty_id: u32,
}

/// Graphics are redrawn at most this often per tile (30 a second), and no
/// more often than twice what the last one cost to make, so a slow
/// protocol (Sixel, iTerm2's PNGs) never swamps the terminal.
const PIXEL_INTERVAL: Duration = Duration::from_millis(33);
const PIXEL_INTERVAL_MAX: Duration = Duration::from_millis(250);

impl Video {
    /// Asks the terminal what it can draw. Call before reading input.
    pub fn detect(want: Option<Mode>) -> Video {
        let truecolor = std::env::var("COLORTERM").is_ok_and(|v| v.contains("truecolor") || v.contains("24bit"))
            || std::env::var("TERM_PROGRAM")
                .is_ok_and(|v| matches!(v.as_str(), "iTerm.app" | "WezTerm" | "ghostty" | "vscode"))
            || std::env::var("KITTY_WINDOW_ID").is_ok();
        let picker = if want == Some(Mode::Blocks) {
            None
        } else {
            Picker::from_query_stdio()
                .ok()
                .filter(|p| p.protocol_type() != ProtocolType::Halfblocks)
        };
        let mode = match (want, &picker) {
            (Some(Mode::Blocks), _) | (_, None) => Mode::Blocks,
            _ => Mode::Pixels,
        };
        Video {
            mode,
            picker,
            truecolor,
            cache: HashMap::new(),
            cost: Duration::ZERO,
            resizer: Resizer::new(),
            kitty_ids: HashMap::new(),
            next_kitty_id: first_kitty_id(),
        }
    }

    pub fn can_use_pixels(&self) -> bool {
        self.picker.is_some()
    }

    /// The protocol's everyday name, for the help line.
    pub fn describe(&self) -> &'static str {
        match (self.mode, self.picker.as_ref().map(Picker::protocol_type)) {
            (Mode::Pixels, Some(ProtocolType::Kitty)) => "Kitty graphics",
            (Mode::Pixels, Some(ProtocolType::Iterm2)) => "iTerm2 images",
            (Mode::Pixels, Some(ProtocolType::Sixel)) => "Sixel",
            _ => "blocks",
        }
    }

    pub fn toggle(&mut self) {
        self.mode = match self.mode {
            Mode::Blocks if self.picker.is_some() => Mode::Pixels,
            _ => Mode::Blocks,
        };
        self.cache.clear();
    }

    /// Forgets tiles not drawn any more.
    pub fn retain(&mut self, keys: &[String]) {
        self.cache.retain(|k, _| keys.contains(k));
        self.kitty_ids.retain(|k, _| keys.contains(k));
    }

    /// Draws `picture` fitted (letterboxed) into `area`.
    pub fn draw(&mut self, frame: &mut Frame, area: Rect, key: &str, picture: &Arc<I420>) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        match (self.mode, &self.picker) {
            (Mode::Pixels, Some(picker)) => {
                let every = (self.cost * 2).clamp(PIXEL_INTERVAL, PIXEL_INTERVAL_MAX);
                let stale = match self.cache.get(key) {
                    Some((old, rect, at, _)) => *rect != area || (!Arc::ptr_eq(old, picture) && at.elapsed() >= every),
                    None => true,
                };
                if stale {
                    let started = Instant::now();
                    let font = picker.font_size();
                    // The tile's exact size in the terminal's pixels, so the
                    // terminal shows the picture without scaling it again.
                    let (pw, ph) = fit(
                        picture.width,
                        picture.height,
                        u32::from(area.width) * u32::from(font.width.max(1)),
                        u32::from(area.height) * u32::from(font.height.max(1)),
                    );
                    let rgb = scaled_rgb(&mut self.resizer, picture, pw, ph);
                    let kitty = (picker.protocol_type() == ProtocolType::Kitty).then(|| {
                        // The same image for this tile every time.
                        self.kitty_ids.get(key).copied().unwrap_or_else(|| {
                            let id = self.next_kitty_id;
                            self.next_kitty_id = self.next_kitty_id.wrapping_add(1).max(1);
                            self.kitty_ids.insert(key.to_string(), id);
                            id
                        })
                    });
                    if let Some(img) = RgbImage::from_raw(rgb.width, rgb.height, rgb.data) {
                        let img = DynamicImage::ImageRgb8(img);
                        let made = match kitty {
                            Some(kitty_id) => kitty_protocol(picker, img, area, kitty_id),
                            None => picker
                                .new_protocol(img, Size::new(area.width, area.height), Resize::Fit(None))
                                .ok(),
                        };
                        if let Some(p) = made {
                            self.cache
                                .insert(key.to_string(), (picture.clone(), area, Instant::now(), p));
                        }
                    }
                    self.cost = started.elapsed();
                }
                if let Some((_, _, _, p)) = self.cache.get(key) {
                    let size = p.size();
                    let inner = centered(area, size.width, size.height);
                    frame.render_widget(Image::new(p), inner);
                }
            }
            _ => draw_blocks(&mut self.resizer, frame.buffer_mut(), area, picture, self.truecolor),
        }
    }
}

/// A Kitty image of `img` (already the tile's pixel size) drawn as image
/// `id`: sent again under the same id, the terminal swaps the picture in
/// place behind the same cells.
fn kitty_protocol(picker: &Picker, img: DynamicImage, area: Rect, id: u32) -> Option<Protocol> {
    let font = picker.font_size();
    let cells = Size::new(
        img.width()
            .div_ceil(u32::from(font.width.max(1)))
            .min(u32::from(area.width)) as u16,
        img.height()
            .div_ceil(u32::from(font.height.max(1)))
            .min(u32::from(area.height)) as u16,
    );
    let caps = picker.capabilities();
    Kitty::new(
        img,
        cells,
        id,
        picker.tmux_detected(),
        caps.contains(&Capability::KittyCompression),
        caps.contains(&Capability::KittySharedMemory),
    )
    .ok()
    .map(Protocol::Kitty)
}

/// A first Kitty image id unlikely to clash with another program's
/// images in the same terminal.
fn first_kitty_id() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    (nanos ^ std::process::id().rotate_left(16)).max(1)
}

/// The picture in RGB at width x height, filtered rather than picking the
/// nearest pixel, which leaves jagged edges and shimmer: brightness with a
/// sharp Catmull-Rom filter, colour with a smooth one, both up to full
/// size so colours stay clean at edges.
pub fn scaled_rgb(resizer: &mut Resizer, picture: &I420, width: u32, height: u32) -> Rgb {
    let (w, h) = (width.max(1), height.max(1));
    let (sw, sh) = (picture.width, picture.height);
    // Brightness carries the detail: a sharp filter. Colour is half size
    // and soft by nature: a cheap smooth one.
    let sharp = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
    let smooth = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    let mut plane = |data: &[u8], pw: u32, ph: u32, tw: u32, th: u32, options: &ResizeOptions| -> Option<Vec<u8>> {
        if pw == tw && ph == th {
            return Some(data.to_vec());
        }
        let src = ImageRef::new(pw, ph, data, PixelType::U8).ok()?;
        let mut dst = Plane::new(tw, th, PixelType::U8);
        resizer.resize(&src, &mut dst, options).ok()?;
        Some(dst.into_vec())
    };
    // Colour stays at half size, as the video carries it.
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let planes = (|| {
        Some((
            plane(&picture.y, sw, sh, w, h, &sharp)?,
            plane(&picture.u, sw / 2, sh / 2, cw, ch, &smooth)?,
            plane(&picture.v, sw / 2, sh / 2, cw, ch, &smooth)?,
        ))
    })();
    let Some((y, u, v)) = planes else {
        return picture.to_rgb(w, h);
    };
    let tables = tables();
    let mut data = vec![0u8; (w * h * 3) as usize];
    for (row, (out, luma)) in data
        .chunks_exact_mut(w as usize * 3)
        .zip(y.chunks_exact(w as usize))
        .enumerate()
    {
        let c = (row / 2) * cw as usize;
        let (u, v) = (&u[c..c + cw as usize], &v[c..c + cw as usize]);
        for (x, (px, &l)) in out.as_chunks_mut::<3>().0.iter_mut().zip(luma).enumerate() {
            let (cu, cv) = (usize::from(u[x / 2]), usize::from(v[x / 2]));
            let l = tables.y[usize::from(l)];
            px[0] = clamp8(l + tables.rv[cv]);
            px[1] = clamp8(l + tables.gu[cu] + tables.gv[cv]);
            px[2] = clamp8(l + tables.bu[cu]);
        }
    }
    Rgb {
        width: w,
        height: h,
        data,
    }
}

/// BT.601 studio-range YUV to RGB in lookup tables (the same sums as
/// moqqy_meet_media's yuv_to_rgb, scaled by 256), built once.
struct Tables {
    y: [i32; 256],
    rv: [i32; 256],
    gu: [i32; 256],
    gv: [i32; 256],
    bu: [i32; 256],
}

fn tables() -> &'static Tables {
    static TABLES: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut t = Tables {
            y: [0; 256],
            rv: [0; 256],
            gu: [0; 256],
            gv: [0; 256],
            bu: [0; 256],
        };
        for i in 0..256 {
            let (c, d) = (i as i32 - 16, i as i32 - 128);
            t.y[i] = 298 * c + 128;
            t.rv[i] = 409 * d;
            t.gu[i] = -100 * d;
            t.gv[i] = -208 * d;
            t.bu[i] = 516 * d;
        }
        t
    })
}

fn clamp8(v: i32) -> u8 {
    (v >> 8).clamp(0, 255) as u8
}

/// The largest w x h with the picture's shape inside max_w x max_h.
fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = (max_w as f64 / w.max(1) as f64).min(max_h as f64 / h.max(1) as f64);
    (((w as f64 * scale) as u32).max(1), ((h as f64 * scale) as u32).max(1))
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// The nearest of the 256 xterm colours, for terminals without true colour
/// (macOS Terminal).
pub fn to_256(r: u8, g: u8, b: u8) -> u8 {
    let level = |v: u8| -> u8 {
        if v < 48 {
            0
        } else if v < 115 {
            1
        } else {
            (v - 35) / 40
        }
    };
    let (lr, lg, lb) = (level(r), level(g), level(b));
    let cube = 16 + 36 * lr + 6 * lg + lb;
    let steps = [0u8, 95, 135, 175, 215, 255];
    let cube_rgb = (steps[lr as usize], steps[lg as usize], steps[lb as usize]);
    let avg = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as u8;
    let gray = if avg > 238 { 23 } else { avg.saturating_sub(3) / 10 };
    let gray_v = 8 + gray * 10;
    let dist = |(x, y, z): (u8, u8, u8)| {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        d(x, r) + d(y, g) + d(z, b)
    };
    if dist((gray_v, gray_v, gray_v)) < dist(cube_rgb) {
        232 + gray
    } else {
        cube
    }
}

/// Two pixels per cell: the top one is the character's colour (▀), the
/// bottom one its background.
pub fn draw_blocks(resizer: &mut Resizer, buf: &mut Buffer, area: Rect, picture: &I420, truecolor: bool) {
    // Cells are about twice as tall as wide, so a cell is 1x2 pixels and
    // the picture keeps its shape.
    let (w, h) = fit(
        picture.width,
        picture.height,
        u32::from(area.width),
        u32::from(area.height) * 2,
    );
    let h = h & !1;
    if w == 0 || h == 0 {
        return;
    }
    let rgb = scaled_rgb(resizer, picture, w, h);
    let cols = w as u16;
    let rows = (h / 2) as u16;
    let x0 = area.x + (area.width - cols.min(area.width)) / 2;
    let y0 = area.y + (area.height - rows.min(area.height)) / 2;
    let colour = |p: [u8; 3]| {
        if truecolor {
            Color::Rgb(p[0], p[1], p[2])
        } else {
            Color::Indexed(to_256(p[0], p[1], p[2]))
        }
    };
    for row in 0..rows.min(area.height) {
        for col in 0..cols.min(area.width) {
            let top = rgb.pixel(u32::from(col), u32::from(row) * 2);
            let bottom = rgb.pixel(u32::from(col), u32::from(row) * 2 + 1);
            if let Some(cell) = buf.cell_mut((x0 + col, y0 + row)) {
                cell.set_symbol("▀").set_fg(colour(top)).set_bg(colour(bottom));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[allow(deprecated)] // A picker without asking a real terminal.
    fn kitty_video() -> Video {
        let mut picker = Picker::from_fontsize((10, 20).into());
        picker.set_protocol_type(ProtocolType::Kitty);
        Video {
            mode: Mode::Pixels,
            picker: Some(picker),
            truecolor: true,
            cache: HashMap::new(),
            cost: Duration::ZERO,
            resizer: Resizer::new(),
            kitty_ids: HashMap::new(),
            next_kitty_id: 7,
        }
    }

    fn draw(term: &mut Terminal<TestBackend>, video: &mut Video, key: &str, pic: &Arc<I420>) -> Buffer {
        term.draw(|f| video.draw(f, Rect::new(0, 0, 16, 9), key, pic)).unwrap();
        term.backend().buffer().clone()
    }

    #[test]
    fn kitty_tiles_replace_their_picture_in_place() {
        let mut video = kitty_video();
        let mut term = Terminal::new(TestBackend::new(16, 9)).unwrap();
        let mut a = I420::black(64, 36);
        a.y.fill(200);
        let b = I420::black(64, 36);
        let first = draw(&mut term, &mut video, "self", &Arc::new(a));
        std::thread::sleep(PIXEL_INTERVAL_MAX);
        let second = draw(&mut term, &mut video, "self", &Arc::new(b));
        // Both pictures were sent, each as image 7.
        let sent = |buf: &Buffer| {
            buf.content()
                .iter()
                .find(|c| c.symbol().contains("_G"))
                .map(|c| c.symbol().to_string())
                .expect("a picture sent")
        };
        assert!(sent(&first).contains("i=7,"), "{}", &sent(&first)[..40]);
        assert!(sent(&second).contains("i=7,"));
        assert_ne!(sent(&first), sent(&second));
        // Every other cell stayed the same, so nothing on screen changes but the picture.
        let changed = first
            .content()
            .iter()
            .zip(second.content())
            .filter(|(x, y)| x != y && !x.symbol().contains("_G"))
            .count();
        assert_eq!(changed, 0);
        // Another tile gets its own image.
        let other = draw(&mut term, &mut video, "them", &Arc::new(I420::black(64, 36)));
        assert!(sent(&other).contains("i=8,"));
    }

    #[test]
    fn colours_map_to_the_xterm_palette() {
        assert_eq!(to_256(0, 0, 0), 16);
        assert_eq!(to_256(255, 255, 255), 231);
        assert_eq!(to_256(255, 0, 0), 196);
        assert_eq!(to_256(128, 128, 128), 244);
    }

    #[test]
    fn blocks_fill_a_letterboxed_area() {
        let mut pic = I420::black(64, 36);
        pic.y.fill(235);
        let area = Rect::new(0, 0, 40, 10);
        let mut buf = Buffer::empty(area);
        draw_blocks(&mut Resizer::new(), &mut buf, area, &pic, true);
        // 16:9 in 40x20 pixels is 35x20: centred columns 2..37.
        assert_eq!(buf[(20, 5)].symbol(), "▀");
        assert_eq!(buf[(0, 5)].symbol(), " ");
        assert!(matches!(buf[(20, 5)].fg, Color::Rgb(r, _, _) if r > 200));
    }

    #[test]
    fn scaling_keeps_colours_and_smooths_edges() {
        // Left half white, right half black, scaled down to an odd width.
        let mut pic = I420::black(64, 36);
        for row in 0..36 {
            pic.y[row * 64..row * 64 + 32].fill(235);
        }
        let rgb = scaled_rgb(&mut Resizer::new(), &pic, 21, 12);
        assert_eq!((rgb.width, rgb.height, rgb.data.len()), (21, 12, 21 * 12 * 3));
        assert!(rgb.pixel(0, 6)[0] > 240, "white stays white");
        assert!(rgb.pixel(20, 6)[0] < 10, "black stays black");
        let edge = rgb.pixel(10, 6)[0];
        assert!(
            edge > 40 && edge < 220,
            "the edge pixel is a blend, not a jagged step: {edge}"
        );
        // Colours come through: a red picture stays red.
        let red = I420::from_rgb_like(64, 36, &[200, 30, 30].repeat(64 * 36), 3, false);
        let px = scaled_rgb(&mut Resizer::new(), &red, 25, 14).pixel(12, 7);
        assert!(px[0] > 180 && px[1] < 60 && px[2] < 60, "{px:?}");
        // The same size is a plain conversion.
        let same = scaled_rgb(&mut Resizer::new(), &pic, 64, 36);
        assert_eq!(same.data, pic.to_rgb(64, 36).data);
    }
}
