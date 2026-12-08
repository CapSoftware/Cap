//! Text recognition on Linux: the system's Tesseract, run as a child process
//! per capture with the image on stdin and its line boxes read back as TSV.
//! Nothing stays loaded between captures. Languages are the trained data the
//! system has installed (`tesseract-ocr-<lang>` packages), the way Windows
//! reads only the OCR languages installed there.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use image::ImageEncoder as _;

use super::format::{Recognized, TextLine};

const PROGRAM: &str = "tesseract";

/// The most a recognition may take before it is given up.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Used when no language is chosen and English is installed.
const DEFAULT_LANGUAGE: &str = "eng";

pub fn recognize_file(path: &Path, language: Option<&str>) -> Result<Recognized, String> {
    let image = image::open(path)
        .map_err(|error| format!("Could not read the image: {error}"))?
        .into_rgba8();
    recognize(image, language)
}

/// Text and QR codes in `image`: the codes are read beside the text, and
/// still come back when Tesseract is not installed.
pub fn recognize(image: image::RgbaImage, language: Option<&str>) -> Result<Recognized, String> {
    let languages = supported_languages();
    if languages.is_empty() {
        let codes = super::qr::decode(&image);
        if codes.is_empty() {
            return Err(missing());
        }
        return Ok(Recognized {
            lines: Vec::new(),
            codes,
            transcript: false,
        });
    }
    let language = pick_language(language, &languages);
    let (mut found, codes) = std::thread::scope(|scope| {
        let codes = scope.spawn(|| super::qr::decode(&image));
        let text = read_text(&image, &language);
        (text, codes.join().unwrap_or_default())
    });
    match found.as_mut() {
        Ok(found) => found.codes = codes,
        // A code read on its own is still a result.
        Err(error) if !codes.is_empty() => {
            tracing::warn!("text recognition failed, keeping the codes: {error}");
            return Ok(Recognized {
                lines: Vec::new(),
                codes,
                transcript: false,
            });
        }
        Err(_) => {}
    }
    found
}

fn read_text(image: &image::RgbaImage, language: &str) -> Result<Recognized, String> {
    let (png, scale) = prepare(image)?;
    let tsv = run(&png, language)?;
    let mut found = parse_tsv(&tsv);
    if scale != 1. {
        for line in &mut found.lines {
            line.x /= scale;
            line.y /= scale;
            line.width /= scale;
            line.height /= scale;
        }
    }
    Ok(found)
}

/// The error recognition ends in when Tesseract, or any of its trained
/// data, is not installed. For the log and to tell this case apart: the user
/// reads the localized bubble (`toast::Kind::NeedsTesseract`).
pub const MISSING: &str = "Tesseract or its trained data is not installed";

fn missing() -> String {
    MISSING.to_string()
}

/// Whether recognition failed only because Tesseract is missing.
pub fn needs_tesseract(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.to_string() == MISSING)
}

/// The command that installs Tesseract and its English data on this
/// distribution, read from `/etc/os-release`; `None` where Cap knows none.
pub fn install_command() -> Option<&'static str> {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|release| install_command_for(&release))
}

/// `ID` first, then each `ID_LIKE` entry, so derivatives (Linux Mint, Pop!_OS,
/// EndeavourOS) get their family's command.
pub(super) fn install_command_for(os_release: &str) -> Option<&'static str> {
    let field = |name: &str| {
        os_release.lines().find_map(|line| {
            line.strip_prefix(name)?
                .strip_prefix('=')
                .map(|value| value.trim().trim_matches('"').to_ascii_lowercase())
        })
    };
    let mut ids: Vec<String> = field("ID").into_iter().collect();
    if let Some(like) = field("ID_LIKE") {
        ids.extend(like.split_whitespace().map(str::to_string));
    }
    ids.iter().find_map(|id| match id.as_str() {
        "debian" | "ubuntu" => Some("sudo apt install tesseract-ocr tesseract-ocr-eng"),
        "fedora" | "rhel" | "centos" => Some("sudo dnf install tesseract tesseract-langpack-eng"),
        "opensuse" | "opensuse-tumbleweed" | "opensuse-leap" | "suse" | "sles" => {
            Some("sudo zypper install tesseract-ocr tesseract-ocr-traineddata-english")
        }
        "arch" | "manjaro" | "endeavouros" => Some("sudo pacman -S tesseract tesseract-data-eng"),
        _ => None,
    })
}

/// The chosen language when it is installed, else English, else the first
/// installed one.
fn pick_language(chosen: Option<&str>, installed: &[String]) -> String {
    chosen
        .filter(|code| installed.iter().any(|installed| installed == code))
        .or_else(|| {
            installed
                .iter()
                .find(|code| *code == DEFAULT_LANGUAGE)
                .map(String::as_str)
        })
        .or_else(|| installed.first().map(String::as_str))
        .unwrap_or(DEFAULT_LANGUAGE)
        .to_string()
}

/// Small screen text reads better enlarged: Tesseract's models are trained
/// on text about 30 px tall. Opaque white goes under any transparency.
fn prepare(image: &image::RgbaImage) -> Result<(Vec<u8>, f32), String> {
    let scale = upscale_for(image.width(), image.height());
    let mut rgb = image::RgbImage::new(image.width(), image.height());
    for (out, pixel) in rgb.pixels_mut().zip(image.pixels()) {
        let alpha = u16::from(pixel[3]);
        let over_white = |value: u8| ((u16::from(value) * alpha + 255 * (255 - alpha)) / 255) as u8;
        *out = image::Rgb([over_white(pixel[0]), over_white(pixel[1]), over_white(pixel[2])]);
    }
    let rgb = if scale != 1. {
        image::imageops::resize(
            &rgb,
            (rgb.width() as f32 * scale).round() as u32,
            (rgb.height() as f32 * scale).round() as u32,
            image::imageops::FilterType::CatmullRom,
        )
    } else {
        rgb
    };
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    )
    .write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
    .map_err(|error| format!("Could not prepare the image: {error}"))?;
    Ok((png, scale))
}

/// Twice the size for selections small enough that it stays cheap; large
/// ones are read as they are.
fn upscale_for(width: u32, height: u32) -> f32 {
    if u64::from(width) * u64::from(height) <= 1_200_000 {
        2.
    } else {
        1.
    }
}

fn run(png: &[u8], language: &str) -> Result<String, String> {
    let mut child = Command::new(PROGRAM)
        .args(["stdin", "stdout", "-l", language, "--psm", "3", "tsv"])
        // One thread: a selection is small, and the default spins every core.
        .env("OMP_THREAD_LIMIT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => missing(),
            _ => format!("Could not start text recognition: {error}"),
        })?;
    let mut stdin = child.stdin.take().ok_or("Could not start text recognition")?;
    let png = png.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&png));
    let (done, finished) = std::sync::mpsc::channel();
    let id = child.id();
    let waiter = std::thread::spawn(move || {
        let output = child.wait_with_output();
        let _ = done.send(());
        output
    });
    if finished.recv_timeout(TIMEOUT).is_err() {
        // SAFETY: `kill` with a pid this process spawned and has not reaped.
        unsafe { libc::kill(id as i32, libc::SIGKILL) };
        let _ = waiter.join();
        return Err("Text recognition took too long".to_string());
    }
    let _ = writer.join();
    let output = waiter
        .join()
        .map_err(|_| "Text recognition stopped".to_string())?
        .map_err(|error| format!("Text recognition failed: {error}"))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Text recognition failed: {}",
            message.lines().last().unwrap_or("no output").trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Tesseract's TSV, one row per word with its block, paragraph and line
/// numbers, joined back into lines with their bounds.
pub(super) fn parse_tsv(tsv: &str) -> Recognized {
    struct Line {
        key: (u32, u32, u32, u32),
        words: Vec<String>,
        bounds: (f32, f32, f32, f32),
    }
    let mut lines: Vec<Line> = Vec::new();
    for row in tsv.lines().skip(1) {
        let fields: Vec<&str> = row.split('\t').collect();
        if fields.len() < 12 || fields[0] != "5" {
            continue;
        }
        let text = fields[11].trim();
        if text.is_empty() {
            continue;
        }
        let number = |index: usize| fields[index].parse::<u32>().unwrap_or(0);
        let float = |index: usize| fields[index].parse::<f32>().unwrap_or(0.);
        let key = (number(1), number(2), number(3), number(4));
        let (left, top) = (float(6), float(7));
        let (right, bottom) = (left + float(8), top + float(9));
        match lines.last_mut().filter(|line| line.key == key) {
            Some(line) => {
                line.words.push(text.to_string());
                let (l, t, r, b) = line.bounds;
                line.bounds = (l.min(left), t.min(top), r.max(right), b.max(bottom));
            }
            None => lines.push(Line {
                key,
                words: vec![text.to_string()],
                bounds: (left, top, right, bottom),
            }),
        }
    }
    Recognized {
        lines: lines
            .into_iter()
            .map(|line| {
                let (left, top, right, bottom) = line.bounds;
                TextLine::new(line.words.join(" "), left, top, right - left, bottom - top)
            })
            .collect(),
        codes: Vec::new(),
        transcript: false,
    }
}

/// The installed languages, as Tesseract names them (`eng`, `deu`,
/// `chi_sim`), less the script and orientation data that are not languages.
pub fn supported_languages() -> Vec<String> {
    let Ok(output) = Command::new(PROGRAM)
        .arg("--list-langs")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    parse_languages(&String::from_utf8_lossy(&output.stdout))
}

pub(super) fn parse_languages(listing: &str) -> Vec<String> {
    let mut codes: Vec<String> = listing
        .lines()
        .skip_while(|line| !line.starts_with("List of available languages"))
        .skip(1)
        .map(str::trim)
        .filter(|code| !code.is_empty() && *code != "osd" && *code != "equ")
        .filter(|code| !code.starts_with("script/"))
        .map(str::to_string)
        .collect();
    codes.sort();
    codes
}

/// Tesseract's names are ISO 639-2 codes with a script suffix at times;
/// the common ones are named, the rest are shown as the code.
pub fn language_name(code: &str, _ui_locale: &str) -> Option<String> {
    Some(
        match code {
            "ara" => "Arabic",
            "bul" => "Bulgarian",
            "cat" => "Catalan",
            "ces" => "Czech",
            "chi_sim" => "Chinese, Simplified",
            "chi_tra" => "Chinese, Traditional",
            "dan" => "Danish",
            "deu" => "German",
            "ell" => "Greek",
            "eng" => "English",
            "fin" => "Finnish",
            "fra" => "French",
            "heb" => "Hebrew",
            "hin" => "Hindi",
            "hrv" => "Croatian",
            "hun" => "Hungarian",
            "ind" => "Indonesian",
            "ita" => "Italian",
            "jpn" => "Japanese",
            "kor" => "Korean",
            "nld" => "Dutch",
            "nor" => "Norwegian",
            "pol" => "Polish",
            "por" => "Portuguese",
            "ron" => "Romanian",
            "rus" => "Russian",
            "slk" => "Slovak",
            "slv" => "Slovenian",
            "spa" => "Spanish",
            "srp" => "Serbian",
            "swe" => "Swedish",
            "tha" => "Thai",
            "tur" => "Turkish",
            "ukr" => "Ukrainian",
            "vie" => "Vietnamese",
            _ => return None,
        }
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TSV: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
1\t1\t0\t0\t0\t0\t0\t0\t800\t200\t-1\t
4\t1\t1\t1\t1\t0\t20\t10\t300\t24\t-1\t
5\t1\t1\t1\t1\t1\t20\t10\t100\t24\t96.1\tScreenshots
5\t1\t1\t1\t1\t2\t130\t12\t40\t22\t95.0\tare
5\t1\t1\t1\t1\t3\t180\t8\t140\t26\t94.2\tsaved.
5\t1\t1\t1\t2\t1\t20\t50\t90\t24\t93.0\tVisit
5\t1\t1\t1\t2\t2\t120\t50\t200\t24\t91.0\thttps://cap.so
5\t1\t2\t1\t1\t1\t20\t120\t10\t24\t20.0\t\x20
";

    #[test]
    fn words_join_into_lines_with_their_bounds() {
        let found = parse_tsv(TSV);
        assert_eq!(found.lines.len(), 2, "{found:?}");
        let first = &found.lines[0];
        assert_eq!(first.text, "Screenshots are saved.");
        assert_eq!((first.x, first.y, first.width, first.height), (20., 8., 300., 26.));
        let second = &found.lines[1];
        assert_eq!(second.text, "Visit https://cap.so");
        assert_eq!((second.x, second.y, second.width, second.height), (20., 50., 300., 24.));
        assert!(found.codes.is_empty());
    }

    #[test]
    fn nothing_read_is_no_lines() {
        assert!(parse_tsv("").lines.is_empty());
        assert!(parse_tsv(TSV.lines().next().unwrap()).lines.is_empty());
    }

    #[test]
    fn installed_languages_leave_out_orientation_and_scripts() {
        let listing = "List of available languages in \"/usr/share/tesseract-ocr/5/tessdata/\" (5):
eng
osd
deu
script/Latin
chi_sim
";
        assert_eq!(parse_languages(listing), ["chi_sim", "deu", "eng"]);
        assert!(parse_languages("").is_empty());
    }

    #[test]
    fn the_chosen_language_is_used_when_installed() {
        let installed = ["deu".to_string(), "eng".to_string(), "fra".to_string()];
        assert_eq!(pick_language(Some("fra"), &installed), "fra");
        assert_eq!(pick_language(Some("jpn"), &installed), "eng");
        assert_eq!(pick_language(None, &installed), "eng");
        assert_eq!(pick_language(None, &["deu".to_string()]), "deu");
    }

    #[test]
    fn small_selections_are_read_enlarged() {
        assert_eq!(upscale_for(400, 300), 2.);
        assert_eq!(upscale_for(1200, 1000), 2.);
        assert_eq!(upscale_for(1920, 1080), 1.);
    }

    #[test]
    fn transparency_reads_as_white() {
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 0]));
        let (png, scale) = prepare(&image).unwrap();
        let back = image::load_from_memory(&png).unwrap().into_rgb8();
        assert_eq!(back.width(), (2. * scale) as u32);
        assert!(back.pixels().all(|pixel| pixel.0 == [255, 255, 255]));
    }

    #[test]
    fn every_named_language_has_a_name() {
        for code in ["eng", "deu", "chi_sim", "chi_tra", "jpn", "fra", "spa"] {
            let name = language_name(code, "en").unwrap();
            assert!(!name.is_empty() && name != code);
        }
        assert_eq!(language_name("xyz", "en"), None);
    }
}
