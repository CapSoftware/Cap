"""Probe-only: make the plain-vs-full pixel test report every mismatch with its size and place."""
import sys

p = "crates/rendering/tests/downscale_filter.rs"
s = open(p).read()
old = """                    assert!(
                        render_with(&gpu, &source, &draw, chosen) == render(&gpu, &source, &draw),
                        "{kind} ratio {ratio} preserve_alpha {preserve_alpha} blur {motion_blur:?}"
                    );
"""
new = """                    {
                        let a = render_with(&gpu, &source, &draw, chosen);
                        let b = render(&gpu, &source, &draw);
                        if a != b {
                            let w = draw.output[0] as usize;
                            let mut n = 0usize;
                            let mut maxd = 0u8;
                            let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
                            let mut first = Vec::new();
                            for (i, (pa, pb)) in a.chunks(4).zip(b.chunks(4)).enumerate() {
                                let d = pa.iter().zip(pb).map(|(p, q)| p.abs_diff(*q)).max().unwrap_or(0);
                                if d > 0 {
                                    n += 1;
                                    maxd = maxd.max(d);
                                    let (x, y) = (i % w, i / w);
                                    x0 = x0.min(x);
                                    y0 = y0.min(y);
                                    x1 = x1.max(x);
                                    y1 = y1.max(y);
                                    if first.len() < 6 {
                                        first.push((x, y, pa.to_vec(), pb.to_vec()));
                                    }
                                }
                            }
                            let a2 = render_with(&gpu, &source, &draw, chosen);
                            let b2 = render(&gpu, &source, &draw);
                            println!(
                                "MISMATCH {kind} ratio {ratio} preserve_alpha {preserve_alpha} blur {motion_blur:?} out {:?} bytes {} vs {}: pixels {n} of {} max {maxd} box ({x0},{y0})-({x1},{y1}) first {first:?} | again: plain_same {} full_same {} plain2_eq_full2 {}",
                                draw.output,
                                a.len(),
                                b.len(),
                                a.len() / 4,
                                a == a2,
                                b == b2,
                                a2 == b2
                            );
                            mismatches += 1;
                        }
                    }
"""
if s.count(old) != 1:
    print("PATCH: assert block not found", s.count(old))
    sys.exit(1)
s = s.replace(old, new)
old2 = "    let mut checked = 0;\n"
if s.count(old2) != 1:
    print("PATCH: counter anchor not found", s.count(old2))
    sys.exit(1)
s = s.replace(old2, "    let mut checked = 0;\n    let mut mismatches = 0;\n")
old3 = """    assert!(
        !gpu.plain_enabled || checked > 100,
        "{checked} draws compared"
    );
"""
if s.count(old3) != 1:
    print("PATCH: tail anchor not found", s.count(old3))
    sys.exit(1)
s = s.replace(old3, old3 + '    println!("COMPARED {checked} draws, {mismatches} mismatching");\n    assert!(mismatches == 0, "{mismatches} mismatching draws");\n')
open(p, "w").write(s)
print("PATCH: applied")
