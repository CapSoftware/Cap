use super::pixel_under;
use crate::target_overlay::AreaRect;
use gpui::{Hsla, RenderImage, Rgba};

#[derive(Clone, Copy, Default)]
pub enum Format {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

impl Format {
    pub fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }

    fn label(self, [r, g, b]: [u8; 3]) -> String {
        match self {
            Self::Hex => format!("#{r:02X}{g:02X}{b:02X}"),
            Self::Rgb => format!("rgb({r}, {g}, {b})"),
            Self::Hsl => {
                let c = Hsla::from(Rgba {
                    r: r as f32 / 255.,
                    g: g as f32 / 255.,
                    b: b as f32 / 255.,
                    a: 1.,
                });
                format!(
                    "hsl({}, {}%, {}%)",
                    (c.h * 360.).round() as u32 % 360,
                    (c.s * 100.).round() as u32,
                    (c.l * 100.).round() as u32
                )
            }
        }
    }

    pub fn sample(
        self,
        image: &RenderImage,
        pointer: (f32, f32),
        display: (f32, f32),
        mode: Sample,
    ) -> Option<String> {
        let size = image.size(0);
        let (w, h) = (size.width.0 as u32, size.height.0 as u32);
        if display.0 <= 0. || display.1 <= 0. || w == 0 || h == 0 {
            return None;
        }
        let bytes = image.as_bytes(0)?;
        let (x, y) = pixel_under(pointer, display, (w, h));
        let rgb = |x: u32, y: u32| {
            let i = (y as usize * w as usize + x as usize) * 4;
            [bytes[i + 2], bytes[i + 1], bytes[i]]
        };
        if bytes.len() / 4 < w as usize * h as usize {
            return None;
        }
        if let Sample::Average(rect) = mode {
            let sx = w as f32 / display.0;
            let sy = h as f32 / display.1;
            if rect.width <= 0. || rect.height <= 0. {
                return None;
            }
            let mut sums = [0u64; 3];
            let mut n = 0;
            for j in (rect.y * sy) as u32..(((rect.y + rect.height) * sy).ceil() as u32).min(h) {
                for i in (rect.x * sx) as u32..(((rect.x + rect.width) * sx).ceil() as u32).min(w) {
                    for (sum, c) in sums.iter_mut().zip(rgb(i, j)) {
                        *sum += u64::from(c)
                    }
                    n += 1;
                }
            }
            return (n > 0).then(|| self.label(sums.map(|s| ((s + n / 2) / n) as u8)));
        }
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
            return None;
        }
        let (x, y) = (x as u32, y as u32);
        if matches!(mode, Sample::Pixel) {
            return Some(self.label(rgb(x, y)));
        }
        // Estimate the background from the local median, then prefer fully
        // covered glyph pixels over antialiased edges on either theme.
        let mut pixels = Vec::with_capacity(225);
        for j in y.saturating_sub(7)..=(y + 7).min(h - 1) {
            for i in x.saturating_sub(7)..=(x + 7).min(w - 1) {
                pixels.push(rgb(i, j));
            }
        }
        let mid = pixels.len() / 2;
        let background: [u8; 3] =
            std::array::from_fn(|k| pixels.select_nth_unstable_by_key(mid, |p| p[k]).1[k]);
        pixels
            .into_iter()
            .max_by_key(|p| {
                p.iter()
                    .zip(background)
                    .map(|(&a, b)| i32::from(a.abs_diff(b)).pow(2))
                    .sum::<i32>()
            })
            .map(|p| self.label(p))
    }
}

pub enum Sample {
    Pixel,
    Text,
    Average(AreaRect),
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scaled_selection_rounds_and_clips() {
        let f = image::RgbaImage::from_fn(4, 2, |x, _| {
            if x == 1 {
                image::Rgba([0, 0, 255, 255])
            } else {
                image::Rgba([255, 0, 0, 255])
            }
        });
        let image = RenderImage::new(smallvec::smallvec![image::Frame::new(f)]);
        let avg = |x, width| {
            Format::Hex.sample(
                &image,
                (0., 0.),
                (2., 1.),
                Sample::Average(AreaRect {
                    x,
                    y: 0.,
                    width,
                    height: 1.,
                }),
            )
        };
        assert_eq!(avg(0., 1.).as_deref(), Some("#800080"));
        assert_eq!(avg(1., 3.).as_deref(), Some("#0000FF"));
        assert_eq!(avg(0.1, 0.), None);
        assert_eq!(avg(2., 1.), None);
        assert_eq!(Format::Hsl.label([128; 3]), "hsl(0, 0%, 50%)");
    }
}
