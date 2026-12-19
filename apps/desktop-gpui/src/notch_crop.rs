//! Display screenshots on a screen with a camera notch: an app in full
//! screen leaves a black strip across the top beside the notch, and the shot
//! leaves it out while the setting is on. macOS only. New installs have it
//! on; people who already use Cap keep what they had until they turn it on.

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use serde_json::{Map, Value};

use crate::store;

pub const SUPPORTED: bool = cfg!(target_os = "macos");

pub const KEY: &str = "cropNotchBand";
const SEEDED_KEY: &str = "cropNotchBandSeeded";

/// A pixel this dark or darker counts as the system's black strip.
const BLACK: u8 = 8;

pub fn enabled() -> bool {
    SUPPORTED && enabled_in(&store::store_section(store::GENERAL_SETTINGS))
}

fn enabled_in(section: &Map<String, Value>) -> bool {
    section.get(KEY).and_then(Value::as_bool).unwrap_or(true)
}

/// Existing installs keep shots as they were (off); new installs get it on.
/// Runs once.
pub fn seed_existing_users() {
    store::update_store_section(store::GENERAL_SETTINGS, seed_section);
}

fn seed_section(section: &mut Map<String, Value>) -> bool {
    if section.get(SEEDED_KEY).and_then(Value::as_bool) == Some(true) {
        return false;
    }
    if store::is_existing_install(section) {
        section.entry(KEY).or_insert(Value::Bool(false));
    }
    section.insert(SEEDED_KEY.into(), Value::Bool(true));
    true
}

/// The notch strip of a display, in points: how tall it is and how tall the
/// display is, so it scales to the captured image.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Band {
    pub top: f64,
    pub display_height: f64,
}

/// The strip for a Display screenshot of `target` when the setting is on and
/// the screen has a camera notch. Main thread: reads the screen's safe area.
pub fn band_for(target: &ScreenCaptureTarget) -> Option<Band> {
    #[cfg(target_os = "macos")]
    {
        let ScreenCaptureTarget::Display { id } = target else {
            return None;
        };
        if !enabled() {
            return None;
        }
        let display = scap_targets::Display::from_id(id)?;
        screen_band(display.raw_handle().inner().id)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = target;
        None
    }
}

#[cfg(target_os = "macos")]
fn screen_band(display_id: u32) -> Option<Band> {
    use objc2::{class, msg_send, runtime::AnyObject, sel};
    use objc2_foundation::{NSEdgeInsets, NSRect, NSString};

    unsafe {
        let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
        if screens.is_null() {
            return None;
        }
        let count: usize = msg_send![screens, count];
        let number_key = NSString::from_str("NSScreenNumber");
        for index in 0..count {
            let screen: *mut AnyObject = msg_send![screens, objectAtIndex: index];
            if screen.is_null() {
                continue;
            }
            let description: *mut AnyObject = msg_send![screen, deviceDescription];
            if description.is_null() {
                continue;
            }
            let number: *mut AnyObject = msg_send![description, objectForKey: &*number_key];
            if number.is_null() {
                continue;
            }
            let id: u32 = msg_send![number, unsignedIntValue];
            if id != display_id {
                continue;
            }
            let has_insets: bool = msg_send![screen, respondsToSelector: sel!(safeAreaInsets)];
            if !has_insets {
                return None;
            }
            let insets: NSEdgeInsets = msg_send![screen, safeAreaInsets];
            let frame: NSRect = msg_send![screen, frame];
            return (insets.top > 0. && frame.size.height > insets.top).then_some(Band {
                top: insets.top,
                display_height: frame.size.height,
            });
        }
        None
    }
}

/// How many rows to cut from the top of `image`: the strip, scaled to the
/// image, when every pixel in it is black. Zero otherwise, so a menu bar, a
/// pointer or anything drawn there keeps the image whole.
pub fn rows_to_crop(image: &image::DynamicImage, band: Option<Band>) -> u32 {
    use image::GenericImageView as _;

    let Some(band) = band else {
        return 0;
    };
    if !(band.top > 0. && band.display_height > band.top) {
        return 0;
    }
    let (width, height) = image.dimensions();
    let rows = (band.top / band.display_height * f64::from(height)).round() as u32;
    if rows == 0 || rows >= height {
        return 0;
    }
    let black = image
        .view(0, 0, width, rows)
        .pixels()
        .all(|(_, _, pixel)| pixel[0] <= BLACK && pixel[1] <= BLACK && pixel[2] <= BLACK);
    if black { rows } else { 0 }
}

pub fn crop(image: image::DynamicImage, rows: u32) -> image::DynamicImage {
    use image::DynamicImage;

    if rows == 0 || rows >= image.height() {
        return image;
    }
    match image {
        DynamicImage::ImageRgb8(image) => DynamicImage::ImageRgb8(drop_top_rows(image, rows)),
        DynamicImage::ImageRgba8(image) => DynamicImage::ImageRgba8(drop_top_rows(image, rows)),
        image => image.crop_imm(0, rows, image.width(), image.height() - rows),
    }
}

fn drop_top_rows<P: image::Pixel>(
    image: image::ImageBuffer<P, Vec<P::Subpixel>>,
    rows: u32,
) -> image::ImageBuffer<P, Vec<P::Subpixel>> {
    let (width, height) = image.dimensions();
    let mut samples = image.into_raw();
    samples.drain(..rows as usize * width as usize * usize::from(P::CHANNEL_COUNT));
    image::ImageBuffer::from_raw(width, height - rows, samples)
        .expect("the rows below the strip fill the image")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgb, RgbImage};

    /// 3024 x 1964 at 2x, a 37 pt strip: 74 rows.
    const BAND: Band = Band {
        top: 37.,
        display_height: 982.,
    };

    fn shot(strip: Rgb<u8>) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(3024, 1964, |_, y| {
            if y < 74 { strip } else { Rgb([200, 120, 40]) }
        }))
    }

    #[test]
    fn a_black_strip_is_cut_to_the_app_below() {
        let image = shot(Rgb([0, 0, 0]));
        assert_eq!(rows_to_crop(&image, Some(BAND)), 74);
        let cropped = crop(image, 74);
        assert_eq!((cropped.width(), cropped.height()), (3024, 1890));
        assert_eq!(cropped.to_rgb8().get_pixel(0, 0), &Rgb([200, 120, 40]));
    }

    #[test]
    fn a_menu_bar_or_a_pointer_keeps_the_image_whole() {
        assert_eq!(rows_to_crop(&shot(Rgb([30, 30, 30])), Some(BAND)), 0);
        let mut pointer = shot(Rgb([0, 0, 0])).to_rgb8();
        pointer.put_pixel(1500, 20, Rgb([255, 255, 255]));
        assert_eq!(
            rows_to_crop(&DynamicImage::ImageRgb8(pointer), Some(BAND)),
            0
        );
    }

    #[test]
    fn no_notch_no_crop() {
        let image = shot(Rgb([0, 0, 0]));
        assert_eq!(rows_to_crop(&image, None), 0);
        let flat = Band {
            top: 0.,
            display_height: 982.,
        };
        assert_eq!(rows_to_crop(&image, Some(flat)), 0);
        assert_eq!(crop(image, 0).height(), 1964);
    }

    fn patterned(width: u32, height: u32) -> [DynamicImage; 3] {
        let value = |x: u32, y: u32, channel: u32| ((x * 7 + y * 13 + channel * 29) % 251) as u8;
        [
            DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
                Rgb([value(x, y, 0), value(x, y, 1), value(x, y, 2)])
            })),
            DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, height, |x, y| {
                image::Rgba([
                    value(x, y, 0),
                    value(x, y, 1),
                    value(x, y, 2),
                    value(x, y, 3),
                ])
            })),
            DynamicImage::ImageLuma8(image::GrayImage::from_fn(width, height, |x, y| {
                image::Luma([value(x, y, 0)])
            })),
        ]
    }

    #[test]
    fn crops_match_crop_imm_for_every_strip_height() {
        for (width, height) in [(1, 2), (3, 5), (17, 9), (64, 33)] {
            for image in patterned(width, height) {
                for rows in 0..=height + 1 {
                    let expected = if rows == 0 || rows >= height {
                        image.clone()
                    } else {
                        image.crop_imm(0, rows, width, height - rows)
                    };
                    let cropped = crop(image.clone(), rows);
                    assert_eq!(cropped.color(), expected.color());
                    assert_eq!(
                        (cropped.width(), cropped.height()),
                        (expected.width(), expected.height())
                    );
                    assert_eq!(
                        cropped.as_bytes(),
                        expected.as_bytes(),
                        "{width}x{height} rows {rows}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "timing benchmark; run with --ignored --nocapture"]
    fn benchmark_notch_crop() {
        use std::time::Instant;

        for (width, height, rows) in [(3024, 1964, 74), (3456, 2234, 76)] {
            for image in patterned(width, height).into_iter().take(2) {
                let mut old = Vec::new();
                let mut new = Vec::new();
                for _ in 0..21 {
                    let input = image.clone();
                    let start = Instant::now();
                    let expected = input.crop_imm(0, rows, width, height - rows);
                    old.push(start.elapsed().as_secs_f64() * 1000.);
                    drop(input);

                    let input = image.clone();
                    let start = Instant::now();
                    let cropped = crop(input, rows);
                    new.push(start.elapsed().as_secs_f64() * 1000.);
                    assert_eq!(cropped.as_bytes(), expected.as_bytes());
                }
                old.sort_by(f64::total_cmp);
                new.sort_by(f64::total_cmp);
                eprintln!(
                    "{width}x{height} {:?} minus {rows} rows: crop_imm {:.2} ms, row drop {:.2} ms",
                    image.color(),
                    old[10],
                    new[10]
                );
            }
        }
    }

    #[test]
    fn new_installs_get_it_on_and_existing_ones_keep_it_off() {
        for (name, mut general, existing) in store::install_profiles() {
            assert!(seed_section(&mut general), "{name}");
            assert_eq!(enabled_in(&general), !existing, "{name}");
            assert!(!seed_section(&mut general), "{name} runs once");
        }
        let mut chosen = Map::new();
        chosen.insert("hasCompletedStartup".into(), Value::Bool(true));
        chosen.insert(KEY.into(), Value::Bool(true));
        seed_section(&mut chosen);
        assert!(enabled_in(&chosen), "a choice already made wins");
    }
}
