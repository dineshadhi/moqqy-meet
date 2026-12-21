//! Pictures: 8-bit I420 (what the video codecs take and give), the camera
//! formats that turn into it, scaling, and RGB for the screen.

/// An 8-bit 4:2:0 picture with tightly packed planes. Width and height are
/// even.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct I420 {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// A picture in RGB, three bytes a pixel, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgb {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 3) as usize;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }
}

fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// BT.601 limited range, what browsers and cameras use for SD and HD video.
fn rgb_to_yuv(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (clamp(y), clamp(u), clamp(v))
}

fn yuv_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = 298 * (i32::from(y) - 16);
    let d = i32::from(u) - 128;
    let e = i32::from(v) - 128;
    [
        clamp((c + 409 * e + 128) >> 8),
        clamp((c - 100 * d - 208 * e + 128) >> 8),
        clamp((c + 516 * d + 128) >> 8),
    ]
}

const fn even(v: u32) -> u32 {
    v & !1
}

impl I420 {
    /// A black picture.
    pub fn black(width: u32, height: u32) -> I420 {
        let (w, h) = (even(width.max(2)), even(height.max(2)));
        let c = ((w / 2) * (h / 2)) as usize;
        I420 {
            width: w,
            height: h,
            y: vec![16; (w * h) as usize],
            u: vec![128; c],
            v: vec![128; c],
        }
    }

    /// Copies planes with any stride into a packed picture.
    #[allow(clippy::too_many_arguments)]
    pub fn from_planes(
        width: u32,
        height: u32,
        y: &[u8],
        y_stride: usize,
        u: &[u8],
        u_stride: usize,
        v: &[u8],
        v_stride: usize,
    ) -> I420 {
        let (w, h) = (even(width) as usize, even(height) as usize);
        let copy = |plane: &[u8], stride: usize, pw: usize, ph: usize| {
            let mut out = Vec::with_capacity(pw * ph);
            for row in 0..ph {
                out.extend_from_slice(&plane[row * stride..row * stride + pw]);
            }
            out
        };
        I420 {
            width: w as u32,
            height: h as u32,
            y: copy(y, y_stride, w, h),
            u: copy(u, u_stride, w / 2, h / 2),
            v: copy(v, v_stride, w / 2, h / 2),
        }
    }

    /// From RGB (or RGBA/BGRA with `step` 4 and `bgr` as needed).
    pub fn from_rgb_like(width: u32, height: u32, data: &[u8], step: usize, bgr: bool) -> I420 {
        let (w, h) = (even(width), even(height));
        let mut out = I420::black(w, h);
        let stride = width as usize * step;
        let px = |x: usize, y: usize| {
            let i = y * stride + x * step;
            let (r, b) = if bgr {
                (data[i + 2], data[i])
            } else {
                (data[i], data[i + 2])
            };
            (i32::from(r), i32::from(data[i + 1]), i32::from(b))
        };
        for y in 0..h as usize {
            for x in 0..w as usize {
                let (r, g, b) = px(x, y);
                out.y[y * w as usize + x] = rgb_to_yuv(r, g, b).0;
            }
        }
        for cy in 0..(h / 2) as usize {
            for cx in 0..(w / 2) as usize {
                let (mut r, mut g, mut b) = (0, 0, 0);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = px(cx * 2 + dx, cy * 2 + dy);
                    r += p.0;
                    g += p.1;
                    b += p.2;
                }
                let (_, u, v) = rgb_to_yuv(r / 4, g / 4, b / 4);
                let i = cy * (w / 2) as usize + cx;
                out.u[i] = u;
                out.v[i] = v;
            }
        }
        out
    }

    /// From packed YUYV (YUY2), the format most webcams give uncompressed.
    pub fn from_yuyv(width: u32, height: u32, data: &[u8], stride: usize) -> I420 {
        let (w, h) = (even(width) as usize, even(height) as usize);
        let mut out = I420::black(w as u32, h as u32);
        for y in 0..h {
            let row = &data[y * stride..];
            for x in 0..w {
                out.y[y * w + x] = row[x * 2];
            }
            if y % 2 == 0 {
                let next = &data[(y + 1) * stride..];
                for cx in 0..w / 2 {
                    let i = cx * 4;
                    let ci = (y / 2) * (w / 2) + cx;
                    out.u[ci] = ((u16::from(row[i + 1]) + u16::from(next[i + 1])) / 2) as u8;
                    out.v[ci] = ((u16::from(row[i + 3]) + u16::from(next[i + 3])) / 2) as u8;
                }
            }
        }
        out
    }

    /// From NV12 (a Y plane, then interleaved U and V), common on Macs.
    pub fn from_nv12(width: u32, height: u32, y: &[u8], y_stride: usize, uv: &[u8], uv_stride: usize) -> I420 {
        let (w, h) = (even(width) as usize, even(height) as usize);
        let mut out = I420::black(w as u32, h as u32);
        for row in 0..h {
            out.y[row * w..row * w + w].copy_from_slice(&y[row * y_stride..row * y_stride + w]);
        }
        for row in 0..h / 2 {
            for cx in 0..w / 2 {
                out.u[row * (w / 2) + cx] = uv[row * uv_stride + cx * 2];
                out.v[row * (w / 2) + cx] = uv[row * uv_stride + cx * 2 + 1];
            }
        }
        out
    }

    /// From a JPEG, which many webcams send at larger sizes (MJPEG).
    pub fn from_jpeg(data: &[u8]) -> Result<I420, String> {
        use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(data), options);
        let pixels = decoder.decode().map_err(|e| e.to_string())?;
        let (w, h) = decoder.dimensions().ok_or("the JPEG has no size")?;
        Ok(I420::from_rgb_like(w as u32, h as u32, &pixels, 3, false))
    }

    /// Scaled to `width` x `height` (made even), averaging the source area
    /// each output pixel covers when shrinking.
    pub fn scale(&self, width: u32, height: u32) -> I420 {
        let (w, h) = (even(width.max(2)), even(height.max(2)));
        if w == self.width && h == self.height {
            return self.clone();
        }
        I420 {
            width: w,
            height: h,
            y: scale_plane(
                &self.y,
                self.width as usize,
                self.height as usize,
                w as usize,
                h as usize,
            ),
            u: scale_plane(
                &self.u,
                self.width as usize / 2,
                self.height as usize / 2,
                w as usize / 2,
                h as usize / 2,
            ),
            v: scale_plane(
                &self.v,
                self.width as usize / 2,
                self.height as usize / 2,
                w as usize / 2,
                h as usize / 2,
            ),
        }
    }

    /// The whole picture in RGB at `width` x `height`.
    pub fn to_rgb(&self, width: u32, height: u32) -> Rgb {
        let (w, h) = (width.max(1) as usize, height.max(1) as usize);
        let mut data = Vec::with_capacity(w * h * 3);
        let (sw, sh) = (self.width as usize, self.height as usize);
        for y in 0..h {
            let sy = (y * sh / h).min(sh - 1);
            for x in 0..w {
                let sx = (x * sw / w).min(sw - 1);
                let c = (sy / 2) * (sw / 2) + sx / 2;
                data.extend_from_slice(&yuv_to_rgb(self.y[sy * sw + sx], self.u[c], self.v[c]));
            }
        }
        Rgb {
            width: w as u32,
            height: h as u32,
            data,
        }
    }

    /// The mean brightness, 0 to 255 (for tests and "is the camera dark").
    pub fn mean_luma(&self) -> u8 {
        if self.y.is_empty() {
            return 0;
        }
        (self.y.iter().map(|&v| u64::from(v)).sum::<u64>() / self.y.len() as u64) as u8
    }
}

fn scale_plane(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh];
    if sw == 0 || sh == 0 {
        return out;
    }
    for y in 0..dh {
        let y0 = y * sh / dh;
        let y1 = ((y + 1) * sh / dh).max(y0 + 1).min(sh);
        for x in 0..dw {
            let x0 = x * sw / dw;
            let x1 = ((x + 1) * sw / dw).max(x0 + 1).min(sw);
            // Average at most a 4x4 block: plenty for camera sizes.
            let (xs, ys) = ((x1 - x0).div_ceil(4), (y1 - y0).div_ceil(4));
            let (mut sum, mut n) = (0u32, 0u32);
            let mut yy = y0;
            while yy < y1 {
                let mut xx = x0;
                while xx < x1 {
                    sum += u32::from(src[yy * sw + xx]);
                    n += 1;
                    xx += xs;
                }
                yy += ys;
            }
            out[y * dw + x] = (sum / n.max(1)) as u8;
        }
    }
    out
}

/// Fits width x height inside max x max, keeping the shape, even sizes
/// (media.js's fitSize).
pub fn fit_size(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let scale = (max_width as f64 / width as f64)
        .min(max_height as f64 / height as f64)
        .min(1.0);
    let even = |v: u32| ((((v as f64) * scale / 2.0).round() as u32) * 2).max(2);
    (even(width), even(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_round_trip_keeps_colours_close() {
        let mut rgb = Vec::new();
        for _ in 0..16 {
            rgb.extend_from_slice(&[200, 40, 60]);
        }
        let pic = I420::from_rgb_like(4, 4, &rgb, 3, false);
        let back = pic.to_rgb(4, 4);
        let [r, g, b] = back.pixel(1, 1);
        assert!((i32::from(r) - 200).abs() < 6 && (i32::from(g) - 40).abs() < 6 && (i32::from(b) - 60).abs() < 6);
    }

    #[test]
    fn yuyv_and_nv12_agree() {
        let (w, h) = (4u32, 2u32);
        // YUYV: Y0 U Y1 V for each pair of pixels.
        let yuyv = [10, 100, 20, 200, 30, 100, 40, 200, 50, 100, 60, 200, 70, 100, 80, 200];
        let a = I420::from_yuyv(w, h, &yuyv, 8);
        let y = [10, 20, 30, 40, 50, 60, 70, 80];
        let uv = [100, 200, 100, 200];
        let b = I420::from_nv12(w, h, &y, 4, &uv, 4);
        assert_eq!(a, b);
    }

    #[test]
    fn scaling_keeps_flat_pictures_flat() {
        let mut pic = I420::black(64, 48);
        pic.y.fill(120);
        let small = pic.scale(16, 12);
        assert_eq!((small.width, small.height), (16, 12));
        assert!(small.y.iter().all(|&v| v == 120));
        let big = pic.scale(100, 76);
        assert!(big.y.iter().all(|&v| v == 120));
    }

    #[test]
    fn fits_like_the_browser() {
        assert_eq!(fit_size(1280, 720, 960, 540), (960, 540));
        assert_eq!(fit_size(640, 480, 960, 540), (640, 480));
        assert_eq!(fit_size(1920, 1080, 640, 640), (640, 360));
    }
}
