//! The soft drop shadow, painted into the pixels around the surface shape.
//!
//! The rail and its cards are layered windows without a system shadow, so
//! the shadow is part of the bitmap. It is laid *under* what has been drawn
//! and only outside the rounded body, the way a CSS `box-shadow` is: the
//! translucent surface is not darkened by its own shadow.

use crate::geom::Rect;

/// `box-shadow: 0 <offset_y> <blur> rgba(0,0,0,<alpha>)`, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub offset_y: f32,
    pub blur: f32,
    pub alpha: f32,
}

/// Signed distance from (`x`, `y`) to a rounded rectangle: negative inside.
fn rounded_rect_distance(x: f32, y: f32, rect: &Rect, radius: f32) -> f32 {
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
    let qx = (x - rect.cx()).abs() - (rect.w / 2.0 - r);
    let qy = (y - rect.cy()).abs() - (rect.h / 2.0 - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

/// Abramowitz and Stegun 7.1.26; absolute error below 1.5e-7.
fn erf(x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let poly = t
        * (0.254_829_6
            + t * (-0.284_496_73 + t * (1.421_413_7 + t * (-1.453_152_1 + t * 1.061_405_4))));
    sign * (1.0 - poly * (-x * x).exp())
}

/// Lay a shadow of the rounded `body` under the premultiplied BGRA `pixels`.
///
/// The blur is a Gaussian with `sigma = blur / 2` applied to the distance
/// from the body's edge, which is exact along straight edges and a close
/// approximation at the corners.
pub fn drop_shadow(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    body: Rect,
    radius: f32,
    shadow: Shadow,
) {
    let (w, h) = (width as usize, height as usize);
    if pixels.len() != w * h * 4 || shadow.alpha <= 0.0 || body.is_empty() {
        return;
    }
    let sigma = (shadow.blur / 2.0).max(0.5);
    let reach = shadow.blur * 1.5 + 1.0;
    let cast = body.offset(0.0, shadow.offset_y);
    for py in 0..h {
        let y = py as f32 + 0.5;
        if y < cast.y - reach || y > cast.bottom() + reach {
            continue;
        }
        for px in 0..w {
            let x = px as f32 + 0.5;
            let i = (py * w + px) * 4;
            let under = pixels[i + 3];
            if under == 255 {
                continue;
            }
            // How much of this pixel lies outside the body.
            let outside = (rounded_rect_distance(x, y, &body, radius) + 0.5).clamp(0.0, 1.0);
            if outside <= 0.0 {
                continue;
            }
            let d = rounded_rect_distance(x, y, &cast, radius);
            if d > reach {
                continue;
            }
            let density = 0.5 * (1.0 - erf(d / (sigma * std::f32::consts::SQRT_2)));
            let a = shadow.alpha * density * outside;
            // Destination-over with black: colour channels do not change.
            let dst = f32::from(under) / 255.0;
            let out = dst + (1.0 - dst) * a;
            pixels[i + 3] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHADOW: Shadow = Shadow {
        offset_y: 8.0,
        blur: 24.0,
        alpha: 0.35,
    };

    fn alpha_at(pixels: &[u8], width: u32, x: u32, y: u32) -> u8 {
        pixels[((y * width + x) * 4 + 3) as usize]
    }

    #[test]
    fn distance_is_signed() {
        let r = Rect::new(10.0, 10.0, 100.0, 40.0);
        assert!(rounded_rect_distance(60.0, 30.0, &r, 16.0) < 0.0);
        assert!((rounded_rect_distance(60.0, 60.0, &r, 16.0) - 10.0).abs() < 1e-4);
        assert!((rounded_rect_distance(0.0, 30.0, &r, 16.0) - 10.0).abs() < 1e-4);
        // The square corner is outside the rounded one.
        assert!(rounded_rect_distance(10.5, 10.5, &r, 16.0) > 0.0);
        assert!((erf(0.0)).abs() < 1e-6);
        assert!((erf(1.0) - 0.842_700_8).abs() < 1e-5);
        assert!((erf(-1.0) + 0.842_700_8).abs() < 1e-5);
    }

    #[test]
    fn shadow_falls_below_and_fades_out() {
        let (w, h) = (200u32, 140u32);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let body = Rect::new(24.0, 16.0, 152.0, 56.0);
        drop_shadow(&mut pixels, w, h, body, 16.0, SHADOW);

        // Nothing under the body itself.
        assert_eq!(alpha_at(&pixels, w, 100, 40), 0);
        // Darkest just below the bottom edge, lighter further down.
        let near = alpha_at(&pixels, w, 100, 73);
        let mid = alpha_at(&pixels, w, 100, 90);
        let far = alpha_at(&pixels, w, 100, 110);
        assert!(near > mid && mid > far, "{near} {mid} {far}");
        assert!(f32::from(near) / 255.0 <= SHADOW.alpha);
        assert!(far <= 4);
        // Weaker above than below (the shadow is offset downwards).
        assert!(alpha_at(&pixels, w, 100, 10) < alpha_at(&pixels, w, 100, 78));
        // The bitmap edges are (almost) clean: no visible cut-off.
        for x in 0..w {
            assert!(alpha_at(&pixels, w, x, 0) <= 6);
            assert!(alpha_at(&pixels, w, x, h - 1) <= 2);
        }
        for y in 0..h {
            assert!(alpha_at(&pixels, w, 0, y) <= 6);
            assert!(alpha_at(&pixels, w, w - 1, y) <= 6);
        }
        // Colour channels stay black.
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0));
    }

    #[test]
    fn opaque_pixels_and_bad_buffers_are_left_alone() {
        let mut pixels = vec![255u8; 4 * 4 * 4];
        drop_shadow(
            &mut pixels,
            4,
            4,
            Rect::new(1.0, 1.0, 2.0, 2.0),
            0.0,
            SHADOW,
        );
        assert!(pixels.iter().all(|&b| b == 255));
        let mut short = vec![0u8; 7];
        drop_shadow(&mut short, 4, 4, Rect::new(1.0, 1.0, 2.0, 2.0), 0.0, SHADOW);
        assert_eq!(short, vec![0u8; 7]);
    }
}
