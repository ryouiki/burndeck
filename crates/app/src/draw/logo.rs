//! Monochrome 24 x 24, even-odd paths from @lobehub/icons-static-svg.
//! Keep the original path data so updates don't require a conversion tool.

use std::sync::OnceLock;

use burndeck_core::Provider;

use crate::geom::{Path, Point, Rect, Seg};
use crate::gfx::Canvas;
use crate::theme::Color;

/// The SVG subset used below. A minus sign or a second dot starts a new
/// number, and arc flags are single digits even when the endpoint abuts them.
struct Data<'a>(&'a str);

impl Data<'_> {
    fn skip(&mut self) {
        self.0 = self.0.trim_start_matches([' ', ',']);
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let raw = self.0;
        self.0 = self.0.strip_prefix('-').unwrap_or(self.0);
        self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_digit());
        if let Some(rest) = self.0.strip_prefix('.') {
            self.0 = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        raw[..raw.len() - self.0.len()].parse().ok()
    }

    fn point(&mut self, origin: Point) -> Option<Point> {
        Some(Point::new(
            origin.x + self.number()?,
            origin.y + self.number()?,
        ))
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let (digit, rest) = self.0.split_at_checked(1)?;
        self.0 = rest;
        match digit {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        }
    }
}

fn parse(data: &str) -> Option<Path> {
    let mut d = Data(data);
    let mut path = Path::new();
    let mut start = Point::default();
    let mut at = start;
    let mut command = ' ';
    let mut open = false;
    loop {
        d.skip();
        let Some(next) = d.0.chars().next() else {
            break;
        };
        if next.is_ascii_alphabetic() {
            command = next;
            d.0 = &d.0[1..];
        }
        let origin = if command.is_ascii_lowercase() {
            at
        } else {
            Point::default()
        };
        let seg = match command.to_ascii_uppercase() {
            'M' => {
                // Filled open subpaths (Grok) are implicitly closed in SVG.
                if open {
                    path.segs.push(Seg::Close);
                }
                open = true;
                start = d.point(origin)?;
                command = if command == 'm' { 'l' } else { 'L' };
                Seg::Move(start)
            }
            _ if !open => return None,
            'L' => Seg::Line(d.point(origin)?),
            'H' => Seg::Line(Point::new(origin.x + d.number()?, at.y)),
            'V' => Seg::Line(Point::new(at.x, origin.y + d.number()?)),
            'C' => Seg::Cubic(d.point(origin)?, d.point(origin)?, d.point(origin)?),
            'A' => {
                // All four assets use circles. Direct2D represents these
                // exactly, without any approximation by cubic curves.
                let r = d.number()?;
                if r <= 0.0 || r != d.number()? || d.number()? != 0.0 {
                    return None;
                }
                Seg::Arc {
                    r,
                    large: d.flag()?,
                    clockwise: d.flag()?,
                    to: d.point(origin)?,
                }
            }
            'Z' => {
                open = false;
                Seg::Close
            }
            _ => return None,
        };
        at = match seg {
            Seg::Move(p) | Seg::Line(p) | Seg::Cubic(_, _, p) | Seg::Arc { to: p, .. } => p,
            Seg::Close => start,
        };
        path.segs.push(seg);
    }
    if open {
        path.segs.push(Seg::Close);
    }
    (!path.segs.is_empty()).then_some(path)
}

fn outline(provider: Provider) -> &'static Path {
    static STAR: OnceLock<Path> = OnceLock::new();
    static KNOT: OnceLock<Path> = OnceLock::new();
    static ARCH: OnceLock<Path> = OnceLock::new();
    static RING: OnceLock<Path> = OnceLock::new();
    let (cache, data) = match provider {
        Provider::Claude => (&STAR, CLAUDE),
        Provider::Codex => (&KNOT, OPENAI),
        Provider::Gemini => (&ARCH, ANTIGRAVITY),
        Provider::Grok => (&RING, GROK),
    };
    cache.get_or_init(|| parse(data).expect("valid embedded logo"))
}

pub fn paint_provider_logo(canvas: &Canvas<'_>, provider: Provider, rect: Rect, color: Color) {
    if rect.is_empty() {
        return;
    }
    // Give the denser knot and arch a little more breathing room.
    let factor = match provider {
        Provider::Codex | Provider::Gemini => 0.94,
        Provider::Claude | Provider::Grok => 1.0,
    };
    let size = rect.w.min(rect.h) * factor;
    let path =
        outline(provider).transformed(size / 24.0, rect.cx() - size / 2.0, rect.cy() - size / 2.0);
    canvas.fill_path(&path, color);
}

const CLAUDE: &str = "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z";
const OPENAI: &str = "M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z";
const ANTIGRAVITY: &str = "M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z";
const GROK: &str = "M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 00-1.829-1A8.975 8.975 0 005.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::{Gfx, Surface};

    #[test]
    fn embedded_paths_have_complete_figures_and_stay_in_viewbox() {
        for (provider, figures, arcs) in [
            (Provider::Claude, 1, 1),
            (Provider::Codex, 8, 8),
            (Provider::Gemini, 1, 0),
            (Provider::Grok, 2, 2),
        ] {
            let path = outline(provider);
            assert!(!path.segs.is_empty());
            let check = |point: Point, epsilon: f32| {
                let bounds = -epsilon..=24.0 + epsilon;
                assert!(
                    bounds.contains(&point.x) && bounds.contains(&point.y),
                    "{provider:?} {point:?}"
                );
            };
            let mut counts = (0, 0, 0);
            for &seg in &path.segs {
                let end = match seg {
                    Seg::Move(p) => {
                        counts.0 += 1;
                        p
                    }
                    Seg::Line(p) => p,
                    Seg::Arc { to, .. } => {
                        counts.1 += 1;
                        to
                    }
                    Seg::Cubic(a, b, p) => {
                        let epsilon = if provider == Provider::Gemini {
                            1.2
                        } else {
                            0.01
                        };
                        check(a, epsilon);
                        check(b, epsilon);
                        p
                    }
                    Seg::Close => {
                        counts.2 += 1;
                        continue;
                    }
                };
                check(end, 0.01);
            }
            assert_eq!(counts, (figures, arcs, figures), "{provider:?}");
        }
    }

    #[test]
    fn every_logo_paints_at_chip_sizes_and_the_knot_has_a_hole() {
        let gfx = Gfx::new().unwrap();
        for provider in Provider::ALL {
            for size in [12, 16, 24] {
                let mut surface = Surface::new(&gfx, size, size).unwrap();
                let rect = Rect::new(0.0, 0.0, size as f32, size as f32);
                surface
                    .draw(&gfx, |c| {
                        paint_provider_logo(c, provider, rect, Color::hex(0xffffff))
                    })
                    .unwrap();
                let pixels = surface.pixels();
                assert!(
                    pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 128),
                    "{provider:?}"
                );
                if provider == Provider::Codex && size == 24 {
                    assert_eq!(pixels[(12 * 24 + 12) * 4 + 3], 0);
                }
            }
        }
    }
}
