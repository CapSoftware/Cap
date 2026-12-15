use cap_enc_gif::GifEncoderWrapper;
use std::{error::Error, hint::black_box, io, path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let fixture = args.next().unwrap_or_default();
    let path = args.next().map(PathBuf::from).ok_or_else(|| {
        io::Error::other("usage: benchmark <texture|ui|screen|static|changing> <output.gif>")
    })?;
    if !matches!(
        fixture.as_str(),
        "texture" | "ui" | "screen" | "static" | "changing"
    ) || args.next().is_some()
    {
        return Err(io::Error::other(
            "usage: benchmark <texture|ui|screen|static|changing> <output.gif>",
        )
        .into());
    }

    let (width, height) = (960usize, 540usize);
    let count = match fixture.as_str() {
        "screen" | "static" => 120,
        _ => 60,
    };
    let frames: Vec<Vec<u8>> = (0..count)
        .map(|frame| render_frame(&fixture, width, height, frame))
        .collect();

    let start = Instant::now();
    let mut encoder = GifEncoderWrapper::new(&path, width as u32, height as u32, 30)?;
    for frame in &frames {
        encoder.add_frame(black_box(frame), width * 4)?;
    }
    encoder.finish()?;
    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
    println!("{elapsed:.3},{}", std::fs::metadata(path)?.len());
    Ok(())
}

fn render_frame(fixture: &str, width: usize, height: usize, frame: usize) -> Vec<u8> {
    if fixture == "static" {
        return render_ui(width, height, 0, false);
    }
    if fixture == "screen" {
        let cycle = frame / 25;
        let phase = frame % 25;
        return render_ui(width, height, cycle * 5 + phase.min(4), true);
    }
    if fixture == "changing" {
        return render_ui(width, height, frame, true);
    }

    let mut bytes = vec![0; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let value = if fixture == "ui" {
                if y < 45 {
                    5
                } else if x < 160 {
                    10
                } else {
                    let sx = x - 160;
                    let sy = y + frame * 3;
                    if sy % 54 < 20 && sx % 340 < 240 {
                        20 + ((sy / 54) % 7) as u8 * 4
                    } else if sy % 54 < 23 && sx % 340 < 280 {
                        9
                    } else {
                        63
                    }
                }
            } else {
                let hash = ((x / 2 + frame * 7) as u32).wrapping_mul(747796405)
                    ^ (y as u32 / 2).wrapping_mul(2891336453);
                ((hash ^ (hash >> 16)) % 64) as u8
            };
            let offset = (y * width + x) * 4;
            bytes[offset..offset + 4].copy_from_slice(&[
                (value & 3) * 85,
                ((value >> 2) & 3) * 85,
                ((value >> 4) & 3) * 85,
                255,
            ]);
        }
    }
    bytes
}

fn render_ui(width: usize, height: usize, content_frame: usize, scrolling: bool) -> Vec<u8> {
    let mut bytes = vec![0; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let value = if y < 45 {
                5
            } else if x < 160 {
                10
            } else {
                let sx = x - 160;
                let sy = y + if scrolling { content_frame * 3 } else { 0 };
                if sy % 54 < 20 && sx % 340 < 240 {
                    20 + ((sy / 54) % 7) as u8 * 4
                } else if sy % 54 < 23 && sx % 340 < 280 {
                    9
                } else {
                    63
                }
            };
            let offset = (y * width + x) * 4;
            bytes[offset..offset + 4].copy_from_slice(&[
                (value & 3) * 85,
                ((value >> 2) & 3) * 85,
                ((value >> 4) & 3) * 85,
                255,
            ]);
        }
    }
    bytes
}
