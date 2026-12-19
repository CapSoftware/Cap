//! The Email and Print portals need a backend (GTK, GNOME or KDE), and a
//! desktop may have neither: the menu offers only those that answered at
//! launch.

use std::{
    os::fd::OwnedFd,
    path::PathBuf,
    sync::atomic::{AtomicU8, Ordering},
};

use ashpd::desktop::print::{Orientation, PageSetup, PrintProxy, Settings};
use gpui::{App, Task};

use crate::platform::LinuxFileDialogParent;

const PROBED: u8 = 1;
const EMAIL: u8 = 2;
const PRINT: u8 = 4;
const OPEN_URI: u8 = 8;

static PORTALS: AtomicU8 = AtomicU8::new(0);

/// Until the portal answers, every hand-off is offered.
pub async fn probe() {
    let (open_uri, email, print) = match ashpd::zbus::Connection::session().await {
        Ok(connection) => (
            exported(&connection, "org.freedesktop.portal.OpenURI").await,
            exported(&connection, "org.freedesktop.portal.Email").await,
            exported(&connection, "org.freedesktop.portal.Print").await,
        ),
        Err(_) => (false, false, false),
    };
    PORTALS.store(portals_bits(open_uri, email, print), Ordering::Release);
    tracing::info!(
        open_uri,
        email,
        print,
        "desktop portals for handing off a capture"
    );
}

/// The portal answers for an interface's `version` only when a backend
/// implements it. Only a clear "not there" hides the hand-off: a portal that
/// is slow or restarting at launch must not remove it until Cap restarts.
async fn exported(connection: &ashpd::zbus::Connection, interface: &str) -> bool {
    match connection
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface, "version"),
        )
        .await
    {
        Ok(_) => true,
        Err(ashpd::zbus::Error::MethodError(name, _, _)) => !portal_lacks(name.as_str()),
        Err(_) => true,
    }
}

fn portal_lacks(error: &str) -> bool {
    matches!(
        error,
        "org.freedesktop.DBus.Error.InvalidArgs"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownProperty"
            | "org.freedesktop.DBus.Error.ServiceUnknown"
    )
}

fn portals_bits(open_uri: bool, email: bool, print: bool) -> u8 {
    PROBED
        | if open_uri { OPEN_URI } else { 0 }
        | if email { EMAIL } else { 0 }
        | if print { PRINT } else { 0 }
}

fn offered(bits: u8, portal: u8) -> bool {
    bits & PROBED == 0 || bits & portal != 0
}

pub fn open_with_available() -> bool {
    offered(PORTALS.load(Ordering::Acquire), OPEN_URI)
}

pub fn email_available() -> bool {
    offered(PORTALS.load(Ordering::Acquire), EMAIL)
}

pub fn print_available() -> bool {
    offered(PORTALS.load(Ordering::Acquire), PRINT)
}

/// A dialog the person closed is not an error.
fn finished<T>(result: Result<T, ashpd::Error>) -> Result<Option<T>, String> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

async fn identifier(parent: Option<LinuxFileDialogParent>) -> Option<ashpd::WindowIdentifier> {
    match parent {
        Some(parent) => parent.identifier().await,
        None => None,
    }
}

fn run(
    cx: &mut App,
    work: impl std::future::Future<Output = Result<(), String>> + Send + 'static,
) -> Task<Result<(), String>> {
    let task = gpui_tokio::Tokio::spawn(cx, work);
    cx.background_executor().spawn(async move {
        task.await
            .map_err(|error| error.to_string())
            .and_then(|result| result)
    })
}

pub fn open_with(
    cx: &mut App,
    parent: Option<LinuxFileDialogParent>,
    path: PathBuf,
) -> Task<Result<(), String>> {
    run(cx, async move {
        let file = std::fs::File::open(&path).map_err(|error| error.to_string())?;
        let identifier = identifier(parent).await;
        let request = ashpd::desktop::open_uri::OpenFileRequest::default()
            .identifier(identifier)
            .ask(true)
            .send_file(&file)
            .await;
        finished(request.and_then(|request| request.response())).map(|_| ())
    })
}

pub fn email(
    cx: &mut App,
    parent: Option<LinuxFileDialogParent>,
    path: PathBuf,
) -> Task<Result<(), String>> {
    run(cx, async move {
        let file = std::fs::File::open(&path).map_err(|error| error.to_string())?;
        let identifier = identifier(parent).await;
        let request = ashpd::desktop::email::EmailRequest::default()
            .identifier(identifier)
            .attach(OwnedFd::from(file))
            .send()
            .await;
        finished(request.and_then(|request| request.response())).map(|_| ())
    })
}

pub fn print(
    cx: &mut App,
    parent: Option<LinuxFileDialogParent>,
    path: PathBuf,
) -> Task<Result<(), String>> {
    run(cx, async move {
        let title = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Cap".to_string());
        let image = tokio::task::spawn_blocking(move || image::open(&path))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        print_document(parent, title, image).await
    })
}

pub fn print_image(
    cx: &mut App,
    parent: Option<LinuxFileDialogParent>,
    title: String,
    image: image::DynamicImage,
) -> Task<Result<(), String>> {
    run(cx, print_document(parent, title, image))
}

async fn print_document(
    parent: Option<LinuxFileDialogParent>,
    title: String,
    image: image::DynamicImage,
) -> Result<(), String> {
    let identifier = identifier(parent).await;
    let proxy = PrintProxy::new().await.map_err(|error| error.to_string())?;
    let landscape = image.width() > image.height();
    let prepared = proxy
        .prepare_print(
            identifier.as_ref(),
            &title,
            Settings::default(),
            PageSetup::default().orientation(if landscape {
                Orientation::Landscape
            } else {
                Orientation::Portrait
            }),
            None,
            true,
        )
        .await;
    let Some(prepared) = finished(prepared.and_then(|request| request.response()))? else {
        return Ok(());
    };
    let page = Page::from_setup(&prepared.page_setup);
    let file = tokio::task::spawn_blocking(move || {
        print_document_file(&image, page, &std::env::temp_dir())
    })
    .await
    .map_err(|error| error.to_string())??;
    let printed = proxy
        .print(
            identifier.as_ref(),
            &title,
            &file,
            Some(prepared.token),
            true,
        )
        .await;
    finished(printed.and_then(|request| request.response())).map(|_| ())
}

/// A page in PDF points (1/72 inch): its size and the margins the printer
/// leaves blank.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

const POINTS_PER_MM: f64 = 72. / 25.4;
const DEFAULT_PAPER_MM: (f64, f64) = (210., 297.);

impl Page {
    /// The portal gives the paper's size in millimetres as it sits in the
    /// printer (portrait) and the margins already turned to the page's
    /// orientation.
    pub fn from_setup(setup: &PageSetup) -> Self {
        let (mut width, mut height) = match (setup.width, setup.height) {
            (Some(width), Some(height)) if width > 0. && height > 0. => (width, height),
            _ => DEFAULT_PAPER_MM,
        };
        let turned = matches!(
            setup.orientation,
            Some(Orientation::Landscape | Orientation::ReverseLandscape)
        );
        if turned != (width > height) {
            std::mem::swap(&mut width, &mut height);
        }
        let margin = |value: Option<f64>| value.filter(|value| *value > 0.).unwrap_or(0.);
        Self {
            width: width * POINTS_PER_MM,
            height: height * POINTS_PER_MM,
            top: margin(setup.margin_top) * POINTS_PER_MM,
            right: margin(setup.margin_right) * POINTS_PER_MM,
            bottom: margin(setup.margin_bottom) * POINTS_PER_MM,
            left: margin(setup.margin_left) * POINTS_PER_MM,
        }
    }

    /// One pixel to a point, never enlarged, as on macOS. Returns
    /// (x, y from the bottom, width, height) in points.
    pub fn place(&self, width: u32, height: u32) -> (f64, f64, f64, f64) {
        let area_width = (self.width - self.left - self.right).max(1.);
        let area_height = (self.height - self.top - self.bottom).max(1.);
        let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
        let scale = (area_width / width).min(area_height / height).min(1.);
        let (drawn_width, drawn_height) = (width * scale, height * scale);
        (
            self.left + (area_width - drawn_width) / 2.,
            self.bottom + (area_height - drawn_height) / 2.,
            drawn_width,
            drawn_height,
        )
    }
}

/// A one-page PDF of `image` placed by [`Page::place`]. Transparent pixels
/// print as white paper. The pixels go in losslessly, as the PNG encoder's
/// compressed rows, which PDF reads with the same predictor.
pub fn image_pdf(image: &image::DynamicImage, page: Page) -> Result<Vec<u8>, String> {
    let (width, height) = (image.width(), image.height());
    let rows = if let Some(rgb) = image.as_rgb8() {
        png_rows(rgb)?
    } else {
        let converted;
        let rgba = if let Some(rgba) = image.as_rgba8() {
            rgba
        } else {
            converted = image.to_rgba8();
            &converted
        };
        let pixels = &rgba.as_raw()[..width as usize * height as usize * 4];
        let rgb = cap_gpui_kernels::codec::flatten_rgba_to_rgb_over_white(pixels);
        let rgb =
            image::RgbImage::from_raw(width, height, rgb).ok_or("Invalid print image size")?;
        png_rows(&rgb)?
    };
    let (x, y, drawn_width, drawn_height) = page.place(width, height);
    let contents = format!("q {drawn_width:.3} 0 0 {drawn_height:.3} {x:.3} {y:.3} cm /Im0 Do Q");

    let mut pdf = Vec::with_capacity(rows.len() + 1024);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = Vec::new();
    let mut object = |pdf: &mut Vec<u8>, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    object(&mut pdf, b"<< /Type /Catalog /Pages 2 0 R >>");
    object(&mut pdf, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    object(
        &mut pdf,
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.3} {:.3}] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>",
            page.width, page.height
        )
        .as_bytes(),
    );
    let mut image_object = format!(
        "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors 3 /BitsPerComponent 8 /Columns {width} >> /Length {} >>\nstream\n",
        rows.len()
    )
    .into_bytes();
    image_object.extend_from_slice(&rows);
    image_object.extend_from_slice(b"\nendstream");
    object(&mut pdf, &image_object);
    object(
        &mut pdf,
        format!(
            "<< /Length {} >>\nstream\n{contents}\nendstream",
            contents.len()
        )
        .as_bytes(),
    );
    let xref = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for offset in &offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    Ok(pdf)
}

fn png_rows(image: &image::RgbImage) -> Result<Vec<u8>, String> {
    let mut png = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut png),
        &image.as_raw()[..image.width() as usize * image.height() as usize * 3],
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    let mut at = 8;
    while at + 8 <= png.len() {
        let length = u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]) as usize;
        let kind = &png[at + 4..at + 8];
        let data = png
            .get(at + 8..at + 8 + length)
            .ok_or("the PNG encoder wrote a short chunk")?;
        if kind == b"IDAT" {
            rows.extend_from_slice(data);
        }
        at += 12 + length;
    }
    if rows.is_empty() {
        return Err("the PNG encoder wrote no image data".to_string());
    }
    Ok(rows)
}

/// The print portal reads the document from a file descriptor, so the PDF
/// goes into an unnamed temporary file: there is no path in the shared
/// temporary folder for anyone else to claim, and nothing to clean up.
fn print_document_file(
    image: &image::DynamicImage,
    page: Page,
    dir: &std::path::Path,
) -> Result<std::fs::File, String> {
    use std::io::{Seek as _, Write as _};
    let pdf = image_pdf(image, page)?;
    let mut file = tempfile::tempfile_in(dir).map_err(|error| error.to_string())?;
    file.write_all(&pdf).map_err(|error| error.to_string())?;
    file.rewind().map_err(|error| error.to_string())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a4() -> Page {
        Page::from_setup(&PageSetup::default())
    }

    #[test]
    fn only_a_clear_answer_hides_a_hand_off() {
        assert!(portal_lacks("org.freedesktop.DBus.Error.InvalidArgs"));
        assert!(portal_lacks("org.freedesktop.DBus.Error.UnknownInterface"));
        assert!(portal_lacks("org.freedesktop.DBus.Error.ServiceUnknown"));
        assert!(!portal_lacks("org.freedesktop.DBus.Error.NoReply"));
        assert!(!portal_lacks("org.freedesktop.DBus.Error.Timeout"));
        assert!(!portal_lacks("org.freedesktop.DBus.Error.NameHasNoOwner"));
    }

    #[test]
    fn hand_offs_are_offered_until_the_portal_answers() {
        assert!(offered(0, OPEN_URI));
        assert!(offered(0, EMAIL));
        assert!(offered(0, PRINT));
        let bits = portals_bits(true, false, true);
        assert!(offered(bits, OPEN_URI));
        assert!(!offered(bits, EMAIL));
        assert!(offered(bits, PRINT));
        let bits = portals_bits(false, true, false);
        assert!(!offered(bits, OPEN_URI));
        assert!(offered(bits, EMAIL));
        assert!(!offered(bits, PRINT));
    }

    #[test]
    fn printing_leaves_no_file_in_the_temporary_folder() {
        use std::io::Read as _;
        use std::os::unix::fs::MetadataExt as _;
        let dir = tempfile::tempdir().unwrap();
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 3));
        let mut file = print_document_file(&image, a4(), dir.path()).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(file.metadata().unwrap().nlink(), 0);
        let mut read = Vec::new();
        file.read_to_end(&mut read).unwrap();
        assert!(read.starts_with(b"%PDF-1.4"));
    }

    #[test]
    fn a_page_with_no_paper_is_a4_portrait() {
        let page = a4();
        assert!((page.width - 595.276).abs() < 0.01);
        assert!((page.height - 841.89).abs() < 0.01);
        assert_eq!(
            (page.top, page.right, page.bottom, page.left),
            (0., 0., 0., 0.)
        );
    }

    #[test]
    fn landscape_turns_the_paper() {
        let setup = PageSetup::default()
            .width(215.9)
            .height(279.4)
            .orientation(Orientation::Landscape)
            .margin_top(10.)
            .margin_left(5.);
        let page = Page::from_setup(&setup);
        assert!(page.width > page.height);
        assert!((page.width - 279.4 * POINTS_PER_MM).abs() < 1e-9);
        assert!((page.top - 10. * POINTS_PER_MM).abs() < 1e-9);
        assert!((page.left - 5. * POINTS_PER_MM).abs() < 1e-9);
    }

    #[test]
    fn a_large_image_is_scaled_down_to_the_margins_and_centred() {
        let page = Page {
            width: 600.,
            height: 800.,
            top: 50.,
            right: 50.,
            bottom: 50.,
            left: 50.,
        };
        let (x, y, width, height) = page.place(1000, 500);
        assert!((width - 500.).abs() < 1e-9);
        assert!((height - 250.).abs() < 1e-9);
        assert!((x - 50.).abs() < 1e-9);
        assert!((y - (50. + (700. - 250.) / 2.)).abs() < 1e-9);
    }

    #[test]
    fn a_small_image_keeps_its_size() {
        let page = a4();
        let (_, _, width, height) = page.place(200, 100);
        assert_eq!((width, height), (200., 100.));
    }

    #[test]
    fn the_pdf_holds_one_page_with_the_image_and_a_correct_index() {
        let mut image = image::RgbaImage::new(3, 2);
        image.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        image.put_pixel(1, 0, image::Rgba([0, 0, 0, 0]));
        let pdf = image_pdf(&image::DynamicImage::ImageRgba8(image), a4()).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Count 1"));
        assert!(text.contains("/Width 3 /Height 2"));
        assert!(text.contains("/Predictor 15 /Colors 3 /BitsPerComponent 8 /Columns 3"));
        assert!(text.trim_end().ends_with("%%EOF"));
        // Offsets count bytes; the image stream is binary, so read the
        // index from the bytes, not from a lossy text copy.
        let tail = pdf.windows(10).rposition(|w| w == b"startxref\n").unwrap() + 10;
        let start: usize = std::str::from_utf8(&pdf[tail..])
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let xref = std::str::from_utf8(&pdf[start..]).unwrap();
        assert!(xref.starts_with("xref\n0 6\n"));
        let entries: Vec<usize> = xref
            .lines()
            .skip(3)
            .take(5)
            .map(|line| line[..10].parse().unwrap())
            .collect();
        for (index, offset) in entries.iter().enumerate() {
            assert!(
                pdf[*offset..].starts_with(format!("{} 0 obj", index + 1).as_bytes()),
                "object {} is not where the index says",
                index + 1
            );
        }
    }

    #[test]
    fn printing_rgb_and_opaque_rgba_produces_the_same_pdf() {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(13, 7, |x, y| {
            image::Rgb([x as u8, y as u8, 203])
        }));
        let rgba = image::DynamicImage::ImageRgba8(image.to_rgba8());
        assert_eq!(
            image_pdf(&image, a4()).unwrap(),
            image_pdf(&rgba, a4()).unwrap()
        );
    }
    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_print_rgb() {
        let input = image::DynamicImage::ImageRgb8(
            image::open(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("docs/main-window-expanded.png"),
            )
            .unwrap()
            .into_rgb8(),
        );
        let expected = image_pdf(&input, a4()).unwrap();
        let mut samples = [0; 21];
        for sample in &mut samples {
            let start = std::time::Instant::now();
            let result = std::hint::black_box(image_pdf(&input, a4()).unwrap());
            *sample = start.elapsed().as_micros();
            assert!(result == expected);
        }
        samples.sort_unstable();
        eprintln!("print_rgb {} us", samples[10]);
    }

    #[test]
    fn the_pdf_rows_decode_to_the_image_over_white() {
        let mut image = image::RgbaImage::new(2, 1);
        image.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
        image.put_pixel(1, 0, image::Rgba([0, 0, 0, 0]));
        let rgb = {
            let rgba = image::DynamicImage::ImageRgba8(image.clone());
            let pdf = image_pdf(&rgba, a4()).unwrap();
            let start = pdf.windows(7).position(|w| w == b"stream\n").unwrap() + 7;
            let length: usize = {
                let text = String::from_utf8_lossy(&pdf[..start]);
                let at = text.rfind("/Length ").unwrap() + 8;
                text[at..]
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap()
            };
            // The same rows framed back into a PNG read as the image.
            let mut png = Vec::new();
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            let chunk = |png: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
                png.extend_from_slice(&(data.len() as u32).to_be_bytes());
                let mut crc = crc32(kind);
                crc = crc32_update(crc, data);
                png.extend_from_slice(kind);
                png.extend_from_slice(data);
                png.extend_from_slice(&(!crc).to_be_bytes());
            };
            let mut header = Vec::new();
            header.extend_from_slice(&2u32.to_be_bytes());
            header.extend_from_slice(&1u32.to_be_bytes());
            header.extend_from_slice(&[8, 2, 0, 0, 0]);
            chunk(&mut png, b"IHDR", &header);
            chunk(&mut png, b"IDAT", &pdf[start..start + length]);
            chunk(&mut png, b"IEND", &[]);
            image::load_from_memory(&png).unwrap().to_rgb8()
        };
        assert_eq!(rgb.get_pixel(0, 0).0, [10, 20, 30]);
        assert_eq!(rgb.get_pixel(1, 0).0, [255, 255, 255]);
    }

    fn crc32(data: &[u8]) -> u32 {
        crc32_update(0xFFFF_FFFF, data)
    }

    fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        crc
    }
}
