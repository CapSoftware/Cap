use ffmpeg::format::Pixel;
use ffmpeg::frame;

fn positive_linesize(frame: &frame::Video, plane: usize) -> Option<usize> {
    if plane >= frame.planes() {
        return None;
    }
    let raw = unsafe { (*frame.as_ptr()).linesize[plane] };
    if raw <= 0 { None } else { Some(raw as usize) }
}

fn covers(stride: usize, row_bytes: usize, height: usize, len: usize) -> bool {
    if row_bytes == 0 || height == 0 {
        return true;
    }
    if stride < row_bytes {
        return false;
    }
    stride
        .checked_mul(height - 1)
        .and_then(|last| last.checked_add(row_bytes))
        .is_some_and(|need| need <= len)
}

fn copy_plane(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    row_bytes: usize,
    height: usize,
) {
    if src_stride == dst_stride && src_stride == row_bytes {
        let total = row_bytes * height;
        dst[..total].copy_from_slice(&src[..total]);
        return;
    }
    for row in 0..height {
        let s = row * src_stride;
        let d = row * dst_stride;
        dst[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
    }
}

pub(crate) fn try_convert(src: &frame::Video, dst: &mut frame::Video) -> bool {
    if src.width() != dst.width() || src.height() != dst.height() {
        return false;
    }
    let to_nv12 = match (src.format(), dst.format()) {
        (Pixel::YUV420P, Pixel::NV12) => true,
        (Pixel::NV12, Pixel::YUV420P) => false,
        _ => return false,
    };

    let width = src.width() as usize;
    let height = src.height() as usize;
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return false;
    }
    if width == 0 || height == 0 {
        return true;
    }

    let Some(src_y_stride) = positive_linesize(src, 0) else {
        return false;
    };
    let Some(dst_y_stride) = positive_linesize(dst, 0) else {
        return false;
    };
    if !covers(src_y_stride, width, height, src.data(0).len())
        || !covers(dst_y_stride, width, height, dst.data(0).len())
    {
        return false;
    }

    let chroma_w = width / 2;
    let chroma_h = height / 2;

    if to_nv12 {
        let (Some(u_stride), Some(v_stride), Some(uv_stride)) = (
            positive_linesize(src, 1),
            positive_linesize(src, 2),
            positive_linesize(dst, 1),
        ) else {
            return false;
        };
        if !covers(u_stride, chroma_w, chroma_h, src.data(1).len())
            || !covers(v_stride, chroma_w, chroma_h, src.data(2).len())
            || !covers(uv_stride, chroma_w * 2, chroma_h, dst.data(1).len())
        {
            return false;
        }
        copy_plane(
            src.data(0),
            src_y_stride,
            dst.data_mut(0),
            dst_y_stride,
            width,
            height,
        );
        interleave_uv(
            src.data(1),
            u_stride,
            src.data(2),
            v_stride,
            dst.data_mut(1),
            uv_stride,
            chroma_w,
            chroma_h,
        );
    } else {
        let (Some(uv_stride), Some(u_stride), Some(v_stride)) = (
            positive_linesize(src, 1),
            positive_linesize(dst, 1),
            positive_linesize(dst, 2),
        ) else {
            return false;
        };
        if !covers(uv_stride, chroma_w * 2, chroma_h, src.data(1).len())
            || !covers(u_stride, chroma_w, chroma_h, dst.data(1).len())
            || !covers(v_stride, chroma_w, chroma_h, dst.data(2).len())
        {
            return false;
        }
        copy_plane(
            src.data(0),
            src_y_stride,
            dst.data_mut(0),
            dst_y_stride,
            width,
            height,
        );
        let uv_ptr = src.data(1).as_ptr();
        let u_ptr = dst.data_mut(1).as_mut_ptr();
        let v_ptr = dst.data_mut(2).as_mut_ptr();
        unsafe {
            deinterleave_uv(
                uv_ptr, uv_stride, u_ptr, u_stride, v_ptr, v_stride, chroma_w, chroma_h,
            );
        }
    }

    true
}

#[allow(clippy::too_many_arguments)]
fn interleave_uv(
    u: &[u8],
    u_stride: usize,
    v: &[u8],
    v_stride: usize,
    uv: &mut [u8],
    uv_stride: usize,
    chroma_w: usize,
    chroma_h: usize,
) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        unsafe {
            avx2::interleave_uv(
                u.as_ptr(),
                u_stride,
                v.as_ptr(),
                v_stride,
                uv.as_mut_ptr(),
                uv_stride,
                chroma_w,
                chroma_h,
            );
        }
        return;
    }

    for row in 0..chroma_h {
        let u_row = &u[row * u_stride..row * u_stride + chroma_w];
        let v_row = &v[row * v_stride..row * v_stride + chroma_w];
        let uv_row = &mut uv[row * uv_stride..row * uv_stride + chroma_w * 2];
        for col in 0..chroma_w {
            uv_row[col * 2] = u_row[col];
            uv_row[col * 2 + 1] = v_row[col];
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn deinterleave_uv(
    uv: *const u8,
    uv_stride: usize,
    u: *mut u8,
    u_stride: usize,
    v: *mut u8,
    v_stride: usize,
    chroma_w: usize,
    chroma_h: usize,
) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        unsafe {
            avx2::deinterleave_uv(uv, uv_stride, u, u_stride, v, v_stride, chroma_w, chroma_h);
        }
        return;
    }

    unsafe {
        for row in 0..chroma_h {
            let uv_row = uv.add(row * uv_stride);
            let u_row = u.add(row * u_stride);
            let v_row = v.add(row * v_stride);
            for col in 0..chroma_w {
                *u_row.add(col) = *uv_row.add(col * 2);
                *v_row.add(col) = *uv_row.add(col * 2 + 1);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn interleave_uv(
        u: *const u8,
        u_stride: usize,
        v: *const u8,
        v_stride: usize,
        uv: *mut u8,
        uv_stride: usize,
        chroma_w: usize,
        chroma_h: usize,
    ) {
        unsafe {
            for row in 0..chroma_h {
                let u_row = u.add(row * u_stride);
                let v_row = v.add(row * v_stride);
                let uv_row = uv.add(row * uv_stride);
                let mut col = 0;
                while col + 32 <= chroma_w {
                    let u_vec = _mm256_loadu_si256(u_row.add(col).cast());
                    let v_vec = _mm256_loadu_si256(v_row.add(col).cast());
                    let lo = _mm256_unpacklo_epi8(u_vec, v_vec);
                    let hi = _mm256_unpackhi_epi8(u_vec, v_vec);
                    let out0 = _mm256_permute2x128_si256::<0x20>(lo, hi);
                    let out1 = _mm256_permute2x128_si256::<0x31>(lo, hi);
                    _mm256_storeu_si256(uv_row.add(col * 2).cast(), out0);
                    _mm256_storeu_si256(uv_row.add(col * 2 + 32).cast(), out1);
                    col += 32;
                }
                while col < chroma_w {
                    *uv_row.add(col * 2) = *u_row.add(col);
                    *uv_row.add(col * 2 + 1) = *v_row.add(col);
                    col += 1;
                }
            }
        }
    }

    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn deinterleave_uv(
        uv: *const u8,
        uv_stride: usize,
        u: *mut u8,
        u_stride: usize,
        v: *mut u8,
        v_stride: usize,
        chroma_w: usize,
        chroma_h: usize,
    ) {
        unsafe {
            let shuf = _mm256_setr_epi8(
                0, 2, 4, 6, 8, 10, 12, 14, 1, 3, 5, 7, 9, 11, 13, 15, 0, 2, 4, 6, 8, 10, 12, 14, 1,
                3, 5, 7, 9, 11, 13, 15,
            );
            for row in 0..chroma_h {
                let uv_row = uv.add(row * uv_stride);
                let u_row = u.add(row * u_stride);
                let v_row = v.add(row * v_stride);
                let mut col = 0;
                while col + 32 <= chroma_w {
                    let in0 = _mm256_loadu_si256(uv_row.add(col * 2).cast());
                    let in1 = _mm256_loadu_si256(uv_row.add(col * 2 + 32).cast());
                    let s0 = _mm256_shuffle_epi8(in0, shuf);
                    let s1 = _mm256_shuffle_epi8(in1, shuf);
                    let u_vec = _mm256_permute4x64_epi64::<0xD8>(_mm256_unpacklo_epi64(s0, s1));
                    let v_vec = _mm256_permute4x64_epi64::<0xD8>(_mm256_unpackhi_epi64(s0, s1));
                    _mm256_storeu_si256(u_row.add(col).cast(), u_vec);
                    _mm256_storeu_si256(v_row.add(col).cast(), v_vec);
                    col += 32;
                }
                while col < chroma_w {
                    *u_row.add(col) = *uv_row.add(col * 2);
                    *v_row.add(col) = *uv_row.add(col * 2 + 1);
                    col += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_yuv420p_nv12_across_widths() {
        ffmpeg::init().unwrap();
        for (w, h) in [
            (2, 2),
            (16, 8),
            (62, 14),
            (64, 16),
            (66, 18),
            (130, 20),
            (320, 180),
        ] {
            let mut src = frame::Video::new(Pixel::YUV420P, w, h);
            let y_stride = src.stride(0);
            for r in 0..h as usize {
                for c in 0..w as usize {
                    src.data_mut(0)[r * y_stride + c] = ((r * 31 + c * 17) & 0xff) as u8;
                }
            }
            let u_stride = src.stride(1);
            let v_stride = src.stride(2);
            for r in 0..(h / 2) as usize {
                for c in 0..(w / 2) as usize {
                    src.data_mut(1)[r * u_stride + c] = ((r * 13 + c * 7 + 3) & 0xff) as u8;
                    src.data_mut(2)[r * v_stride + c] = ((r * 19 + c * 11 + 9) & 0xff) as u8;
                }
            }

            let mut nv12 = frame::Video::new(Pixel::NV12, w, h);
            assert!(try_convert(&src, &mut nv12));
            let uv_stride = nv12.stride(1);
            for r in 0..(h / 2) as usize {
                for c in 0..(w / 2) as usize {
                    assert_eq!(
                        nv12.data(1)[r * uv_stride + c * 2],
                        src.data(1)[r * u_stride + c],
                        "u mismatch at {w}x{h} ({r},{c})"
                    );
                    assert_eq!(
                        nv12.data(1)[r * uv_stride + c * 2 + 1],
                        src.data(2)[r * v_stride + c],
                        "v mismatch at {w}x{h} ({r},{c})"
                    );
                }
            }

            let mut back = frame::Video::new(Pixel::YUV420P, w, h);
            assert!(try_convert(&nv12, &mut back));
            for r in 0..h as usize {
                let s0 = r * src.stride(0);
                let b0 = r * back.stride(0);
                assert_eq!(
                    &src.data(0)[s0..s0 + w as usize],
                    &back.data(0)[b0..b0 + w as usize]
                );
            }
            for r in 0..(h / 2) as usize {
                let s1 = r * src.stride(1);
                let b1 = r * back.stride(1);
                assert_eq!(
                    &src.data(1)[s1..s1 + (w / 2) as usize],
                    &back.data(1)[b1..b1 + (w / 2) as usize]
                );
                let s2 = r * src.stride(2);
                let b2 = r * back.stride(2);
                assert_eq!(
                    &src.data(2)[s2..s2 + (w / 2) as usize],
                    &back.data(2)[b2..b2 + (w / 2) as usize]
                );
            }
        }
    }
}
