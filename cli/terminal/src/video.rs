//! Pictures in the terminal: real pixels through a graphics protocol
//! (Kitty, iTerm2, Sixel) where the terminal has one, else two coloured
//! half-blocks per character cell.

use image::{DynamicImage, RgbImage};
use moqqy_meet_media::image::I420;
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::Color;
use ratatui::Frame;
use ratatui_image::picker::{Picker, ProtocolType};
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
    /// Per tile: the picture last turned into a protocol, and when.
    cache: HashMap<String, (usize, Rect, Instant, Protocol)>,
}

/// Graphics are redrawn at most this often per tile: sending pictures
/// through the terminal costs far more than half-blocks.
const PIXEL_INTERVAL: Duration = Duration::from_millis(100);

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
    }

    /// Draws `picture` fitted (letterboxed) into `area`.
    pub fn draw(&mut self, frame: &mut Frame, area: Rect, key: &str, picture: &Arc<I420>) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        match (self.mode, &self.picker) {
            (Mode::Pixels, Some(picker)) => {
                let id = Arc::as_ptr(picture) as usize;
                let stale = match self.cache.get(key) {
                    Some((old, rect, at, _)) => *rect != area || (*old != id && at.elapsed() >= PIXEL_INTERVAL),
                    None => true,
                };
                if stale {
                    let font = picker.font_size();
                    let (pw, ph) = fit(
                        picture.width,
                        picture.height,
                        u32::from(area.width) * u32::from(font.width.max(1)),
                        u32::from(area.height) * u32::from(font.height.max(1)),
                    );
                    let rgb = picture.to_rgb(pw.min(960), ph.min(720));
                    if let Some(img) = RgbImage::from_raw(rgb.width, rgb.height, rgb.data) {
                        if let Ok(p) = picker.new_protocol(
                            DynamicImage::ImageRgb8(img),
                            Size::new(area.width, area.height),
                            Resize::Fit(None),
                        ) {
                            self.cache.insert(key.to_string(), (id, area, Instant::now(), p));
                        }
                    }
                }
                if let Some((_, _, _, p)) = self.cache.get(key) {
                    let size = p.size();
                    let inner = centered(area, size.width, size.height);
                    frame.render_widget(Image::new(p), inner);
                }
            }
            _ => draw_blocks(frame.buffer_mut(), area, picture, self.truecolor),
        }
    }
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
pub fn draw_blocks(buf: &mut Buffer, area: Rect, picture: &I420, truecolor: bool) {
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
    let rgb = picture.to_rgb(w, h);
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
        draw_blocks(&mut buf, area, &pic, true);
        // 16:9 in 40x20 pixels is 35x20: centred columns 2..37.
        assert_eq!(buf[(20, 5)].symbol(), "▀");
        assert_eq!(buf[(0, 5)].symbol(), " ");
        assert!(matches!(buf[(20, 5)].fg, Color::Rgb(r, _, _) if r > 200));
    }
}
