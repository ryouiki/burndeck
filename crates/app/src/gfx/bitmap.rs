//! An owned pixel buffer for offscreen work: compositing and PNG output.

use std::path::Path;

use super::{png, GfxError, Result};
use crate::theme::Color;

/// Premultiplied BGRA pixels, top-down, `width * 4` bytes per row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Bitmap {
    /// A fully transparent bitmap.
    pub fn new(width: u32, height: u32) -> Bitmap {
        Bitmap {
            width,
            height,
            data: vec![0; width as usize * height as usize * 4],
        }
    }

    /// Wrap premultiplied pixels. A buffer of the wrong length is replaced by
    /// a transparent one.
    pub fn from_premultiplied(width: u32, height: u32, data: Vec<u8>) -> Bitmap {
        if data.len() == width as usize * height as usize * 4 {
            Bitmap {
                width,
                height,
                data,
            }
        } else {
            Bitmap::new(width, height)
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.data
    }

    /// `[b, g, r, a]` (premultiplied) at a pixel; transparent outside.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ]
    }

    /// Source-over `src` with its top-left corner at (`x`, `y`); parts that
    /// fall outside are dropped.
    pub fn blit_over(&mut self, src: &Bitmap, x: i32, y: i32) {
        for sy in 0..src.height as i32 {
            let dy = y + sy;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            for sx in 0..src.width as i32 {
                let dx = x + sx;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let s = (sy as usize * src.width as usize + sx as usize) * 4;
                let d = (dy as usize * self.width as usize + dx as usize) * 4;
                let inv = 255 - u32::from(src.data[s + 3]);
                for c in 0..4 {
                    let under = u32::from(self.data[d + c]);
                    let over = u32::from(src.data[s + c]);
                    self.data[d + c] = (over + (under * inv + 127) / 255).min(255) as u8;
                }
            }
        }
    }

    /// The same picture on an opaque backdrop produced by `backdrop(x, y)`.
    pub fn flattened(&self, backdrop: impl Fn(u32, u32) -> Color) -> Bitmap {
        let mut out = Bitmap::new(self.width, self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                let i = (y as usize * self.width as usize + x as usize) * 4;
                let bg = backdrop(x, y);
                let inv = 255 - u32::from(self.data[i + 3]);
                for (c, channel) in [bg.b, bg.g, bg.r].into_iter().enumerate() {
                    let under = (channel.clamp(0.0, 1.0) * 255.0).round() as u32;
                    let over = u32::from(self.data[i + c]);
                    out.data[i + c] = (over + (under * inv + 127) / 255).min(255) as u8;
                }
                out.data[i + 3] = 255;
            }
        }
        out
    }

    /// Every pixel repeated `factor` times in both directions (no smoothing),
    /// for inspecting a render pixel by pixel.
    pub fn zoomed(&self, factor: u32) -> Bitmap {
        let factor = factor.clamp(1, 16);
        let mut out = Bitmap::new(self.width * factor, self.height * factor);
        let (w, f) = (self.width as usize, factor as usize);
        for (i, px) in self.data.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i % w, i / w);
            for dy in 0..f {
                let row = ((y * f + dy) * w * f + x * f) * 4;
                for dx in 0..f {
                    out.data[row + dx * 4..row + dx * 4 + 4].copy_from_slice(px);
                }
            }
        }
        out
    }

    /// Straight-alpha BGRA, as PNG wants it.
    pub fn to_straight(&self) -> Vec<u8> {
        let mut out = self.data.clone();
        for px in out.as_chunks_mut::<4>().0 {
            let a = u32::from(px[3]);
            if a == 0 {
                px[..3].fill(0);
            } else if a < 255 {
                for c in &mut px[..3] {
                    *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        out
    }

    pub fn save_png(&self, path: &Path) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            return Err(GfxError::new("PNG: empty bitmap"));
        }
        png::write_png(path, self.width, self.height, &self.to_straight())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, px: [u8; 4]) -> Bitmap {
        Bitmap::from_premultiplied(width, height, px.repeat((width * height) as usize))
    }

    #[test]
    fn wrong_length_gives_a_transparent_bitmap() {
        let b = Bitmap::from_premultiplied(2, 2, vec![1, 2, 3]);
        assert_eq!(b.pixels(), &[0u8; 16][..]);
        assert_eq!(b.pixel(5, 5), [0; 4]);
    }

    #[test]
    fn blit_is_source_over_and_clips() {
        let mut dst = solid(4, 4, [255, 0, 0, 255]);
        // 50% white, premultiplied.
        let src = solid(2, 2, [128, 128, 128, 128]);
        dst.blit_over(&src, 3, 3);
        assert_eq!(dst.pixel(2, 2), [255, 0, 0, 255], "untouched");
        assert_eq!(dst.pixel(3, 3), [255, 128, 128, 255]);
        dst.blit_over(&src, -5, -5);
        dst.blit_over(&src, 10, 10);
        assert_eq!(dst.pixel(0, 0), [255, 0, 0, 255]);
        // Onto transparent pixels the source is copied.
        let mut empty = Bitmap::new(2, 2);
        empty.blit_over(&src, 0, 0);
        assert_eq!(empty.pixel(1, 1), [128, 128, 128, 128]);
    }

    #[test]
    fn flatten_and_unpremultiply() {
        let half_red = solid(1, 1, [0, 0, 128, 128]);
        let flat = half_red.flattened(|_, _| Color::hex(0x0000FF));
        assert_eq!(flat.pixel(0, 0), [127, 0, 128, 255]);
        assert_eq!(half_red.to_straight(), vec![0, 0, 255, 128]);
        assert_eq!(Bitmap::new(1, 1).to_straight(), vec![0, 0, 0, 0]);
        assert_eq!(
            solid(1, 1, [9, 8, 7, 255]).to_straight(),
            vec![9, 8, 7, 255]
        );
    }

    #[test]
    fn zoom_repeats_pixels() {
        let mut b = Bitmap::new(2, 1);
        b.blit_over(&solid(1, 1, [1, 2, 3, 255]), 1, 0);
        let z = b.zoomed(3);
        assert_eq!((z.width(), z.height()), (6, 3));
        assert_eq!(z.pixel(2, 2), [0; 4]);
        assert_eq!(z.pixel(3, 0), [1, 2, 3, 255]);
        assert_eq!(z.pixel(5, 2), [1, 2, 3, 255]);
        assert_eq!(b.zoomed(0), b);
    }
}
