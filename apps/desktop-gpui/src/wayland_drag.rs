//! Dragging a file out of Cap on Linux. On Wayland the drag is a data source
//! on the surface the press landed in (gpui's `start_file_drag`), offering
//! the file as a `text/uri-list`, which file managers copy and browsers take
//! as an upload, with a small picture of the image under the pointer, as on
//! macOS. On X11 it is the XDND sender in `x11_drag`, which moves the file
//! only.

use std::path::Path;

use gpui::{DragIcon, DragIconSource, Window};

use crate::x11_drag::Outcome;

/// Longest side of the picture under the pointer, in points, when the caller
/// gives no size.
const ICON_SIDE: f64 = 160.;

/// Starts dragging `file` from the press being handled now. `picture` is the
/// image drawn under the pointer on Wayland, at the given size in points or
/// fitted in [`ICON_SIDE`]; gpui reads it off the main thread after the drag
/// has started. False when no drag started.
pub fn begin(
    window: &Window,
    file: &Path,
    picture: Option<(&Path, Option<(f64, f64)>)>,
    done: impl FnOnce(Outcome) + Send + 'static,
) -> bool {
    if !cap_recording::screenshot::uses_wayland_portal() {
        return crate::x11_drag::start(file, done);
    }
    let Some(uri) = crate::x11_drag::file_uri(file) else {
        return false;
    };
    let scale = window.scale_factor().ceil().max(1.) as u32;
    let icon = picture.map(|(path, size)| {
        let path = path.to_path_buf();
        Box::new(move || icon(&path, size, scale)) as DragIconSource
    });
    let started = window.start_file_drag(&uri_list(&uri), icon, move |end| {
        let outcome = Outcome {
            dropped: end.dropped,
            keep: end.alt,
        };
        tracing::info!(?outcome, "file drag ended");
        done(outcome);
    });
    if started {
        tracing::info!(%uri, "file drag started");
    } else {
        tracing::warn!("the Wayland file drag did not start");
    }
    started
}

fn uri_list(uri: &str) -> String {
    format!("{uri}\r\n")
}

fn icon(path: &Path, size: Option<(f64, f64)>, scale: u32) -> Option<DragIcon> {
    let image = image::open(path)
        .inspect_err(|error| tracing::warn!(%error, "drag picture unreadable"))
        .ok()?;
    let (width, height) = icon_pixels((image.width(), image.height()), size, scale);
    let rgba = image.thumbnail_exact(width, height).into_rgba8();
    Some(DragIcon {
        width,
        height,
        scale,
        pixels: premultiplied_bgra(rgba.into_raw()),
    })
}

/// The picture's size in pixels: `size` points, or the image fitted in
/// [`ICON_SIDE`] points without growing it, at `scale` pixels a point. Points
/// are rounded first: the compositor rejects a drag icon whose buffer does not
/// divide by its scale.
fn icon_pixels(image: (u32, u32), size: Option<(f64, f64)>, scale: u32) -> (u32, u32) {
    let (width, height) = (f64::from(image.0.max(1)), f64::from(image.1.max(1)));
    let (points_wide, points_high) = size.unwrap_or_else(|| {
        let fit = (ICON_SIDE / width.max(height)).min(1.);
        (width * fit, height * fit)
    });
    let pixels = |points: f64| (points.round() as u32).max(1) * scale;
    (pixels(points_wide), pixels(points_high))
}

/// RGBA as the compositor's ARGB8888 wants it: little-endian BGRA with the
/// colour multiplied by its alpha.
fn premultiplied_bgra(mut rgba: Vec<u8>) -> Vec<u8> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        let times = |channel: u8| ((u16::from(channel) * u16::from(a) + 127) / 255) as u8;
        *pixel = [times(b), times(g), times(r), a];
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_uri_list_is_one_line_ending_in_crlf() {
        let uri = crate::x11_drag::file_uri(Path::new("/tmp/Cap 2026-12-08 at 20.10.png")).unwrap();
        assert_eq!(
            uri_list(&uri),
            "file:///tmp/Cap%202026-12-08%20at%2020.10.png\r\n"
        );
    }

    #[test]
    fn a_given_size_is_drawn_at_the_display_scale() {
        assert_eq!(icon_pixels((3840, 2160), Some((130., 73.)), 1), (130, 73));
        assert_eq!(icon_pixels((3840, 2160), Some((130., 73.)), 2), (260, 146));
    }

    #[test]
    fn without_a_size_the_picture_fits_its_longest_side_and_never_grows() {
        assert_eq!(icon_pixels((3840, 2160), None, 1), (160, 90));
        assert_eq!(icon_pixels((1080, 1920), None, 2), (180, 320));
        assert_eq!(icon_pixels((40, 20), None, 1), (40, 20));
        assert_eq!(icon_pixels((0, 0), None, 1), (1, 1));
    }

    #[test]
    fn the_picture_divides_by_its_scale() {
        for scale in 1..=3 {
            for width in 1..=64 {
                for height in 1..=64 {
                    let fitted = icon_pixels((width, height), None, scale);
                    let sized = icon_pixels(
                        (3840, 2160),
                        Some((f64::from(width) * 0.37, f64::from(height) * 1.61)),
                        scale,
                    );
                    for (w, h) in [fitted, sized] {
                        assert_eq!(
                            (w % scale, h % scale),
                            (0, 0),
                            "{width}x{height} at {scale}: {w}x{h}"
                        );
                    }
                }
            }
            for size in [(1000, 333), (333, 1000), (1, 1), (3840, 2160)] {
                let (w, h) = icon_pixels(size, None, scale);
                assert_eq!((w % scale, h % scale), (0, 0), "{size:?} at {scale}: {w}x{h}");
            }
        }
        assert_eq!(icon_pixels((1000, 333), None, 2), (320, 106));
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_wayland_icon() {
        let pixels: Vec<u8> = (0..320 * 180)
            .flat_map(|i| [i as u8, 125, 191, (i / 320) as u8])
            .collect();
        let expected: Vec<_> = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|px| {
                let scale = |v: u8| ((u32::from(v) * u32::from(px[3]) + 127) / 255) as u8;
                [scale(px[2]), scale(px[1]), scale(px[0]), px[3]]
            })
            .collect();
        let mut samples = [0; 21];
        for sample in &mut samples {
            let input = pixels.clone();
            let start = std::time::Instant::now();
            let result = std::hint::black_box(premultiplied_bgra(input));
            *sample = start.elapsed().as_micros();
            assert!(result == expected);
        }
        samples.sort_unstable();
        eprintln!("wayland_icon {} us", samples[10]);
    }

    #[test]
    fn pixels_become_premultiplied_bgra() {
        let rgba = [255, 128, 0, 255, 255, 255, 255, 128, 10, 20, 30, 0];
        assert_eq!(
            premultiplied_bgra(rgba.to_vec()),
            vec![0, 128, 255, 255, 128, 128, 128, 128, 0, 0, 0, 0]
        );
    }
}
