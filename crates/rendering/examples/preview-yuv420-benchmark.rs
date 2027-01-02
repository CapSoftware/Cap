use cap_rendering::cpu_yuv::{YuvMatrix, nv12_to_rgba_simd, yuv420p_to_rgba_simd};
use std::{hint::black_box, io::Read, time::Instant};

fn main() {
    let mut args = std::env::args().skip(1).map(|s| s.parse::<u32>().unwrap());
    let (w, h) = (args.next().unwrap(), args.next().unwrap());
    assert!(w > 0 && h > 0 && w.is_multiple_of(2) && h.is_multiple_of(2));
    let pixels = w as usize * h as usize;
    let mut frames = vec![0; 8 * (pixels + pixels / 2)];
    std::io::stdin()
        .read_exact(&mut frames)
        .expect("pipe eight raw yuv420p frames to stdin");
    let mut rgba = vec![0; pixels * 4];
    for format in ["yuv420p", "nv12"] {
        if format == "nv12" {
            for frame in frames.chunks_exact_mut(pixels + pixels / 2) {
                let chroma = &mut frame[pixels..];
                let planar = chroma.to_vec();
                for (i, pair) in chroma.chunks_exact_mut(2).enumerate() {
                    pair.copy_from_slice(&[planar[i], planar[i + pixels / 4]]);
                }
            }
        }
        let mut samples = Vec::new();
        for pass in 0..18 {
            let start = Instant::now();
            for frame in frames.chunks_exact(pixels + pixels / 2) {
                let (y, uv) = frame.split_at(pixels);
                if format == "nv12" {
                    nv12_to_rgba_simd(y, uv, w, h, w, w, &mut rgba, YuvMatrix::Bt709);
                } else {
                    let (u, v) = uv.split_at(pixels / 4);
                    yuv420p_to_rgba_simd(y, u, v, w, h, w, w / 2, &mut rgba, YuvMatrix::Bt709);
                }
                black_box(&rgba);
            }
            if pass >= 3 {
                samples.push(start.elapsed() / 8);
            }
        }
        samples.sort_unstable();
        println!(
            "{w}x{h} {format} median {:?}/frame",
            samples[samples.len() / 2]
        );
    }
}
