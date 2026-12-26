use std::sync::LazyLock;

fn smooth_alpha(image_motion: f32) -> f32 {
    let motion = ((image_motion - 0.01) / 0.06).clamp(0.0, 1.0);
    0.18 + motion * 0.72
}

static ALPHA_LUT: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|motion| smooth_alpha(f32::from(motion as u8) / 255.0)));

pub struct MaskRefiner {
    width: usize,
    previous_frame: Vec<u8>,
    frame_difference: Vec<u8>,
    row_motion: Vec<u8>,
    motion_history: Vec<u8>,
    components: Components,
    near_subject: Vec<bool>,
}

impl MaskRefiner {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            previous_frame: vec![0; width * height * 4],
            frame_difference: vec![0; width * height],
            row_motion: vec![0; width * height],
            motion_history: vec![0; width * height],
            components: Components::default(),
            near_subject: Vec::new(),
        }
    }

    pub fn refine(
        &mut self,
        mask: &mut [f32],
        previous: &[f32],
        frame: &mut Vec<u8>,
        initialized: bool,
    ) {
        self.remove_weak_regions(mask);
        if initialized {
            compute_frame_difference(frame, &self.previous_frame, &mut self.frame_difference);
            // 3x3 neighbourhood max, separably: along rows, then columns.
            let width = self.width;
            dilate_rows_max3(&self.frame_difference, &mut self.row_motion, width);
            let height = mask.len() / width;
            let alpha_lut = &*ALPHA_LUT;
            for y in 0..height {
                let above = &self.row_motion[y.saturating_sub(1) * width..][..width];
                let current = &self.row_motion[y * width..][..width];
                let below = &self.row_motion[(y + 1).min(height - 1) * width..][..width];
                let start = y * width;
                smooth_row_with_motion(
                    above,
                    current,
                    below,
                    &mut self.motion_history[start..][..width],
                    &mut mask[start..][..width],
                    &previous[start..][..width],
                    alpha_lut,
                );
            }
        } else {
            self.motion_history.fill(0);
        }
        std::mem::swap(&mut self.previous_frame, frame);
    }

    /// Fills pockets inside the person that the background cannot reach from
    /// the frame edge. Segmentation dips over printed logos, glasses glare
    /// and bright jewellery; the guided filter then sharpens those dips into
    /// holes shaped like the detail. Pockets larger than `max_area` samples
    /// are left alone, so a real gap such as an arm on a hip stays open.
    #[cfg(any(target_os = "macos", test))]
    pub fn fill_holes(&mut self, mask: &mut [f32], max_area: usize) {
        const SOLID: f32 = 0.9;
        let width = self.width;
        let components = &mut self.components;
        components.label_lt(mask, width, SOLID);
        components.sizes.clear();
        components.sizes.resize(components.runs.len(), 0);
        components.flags.clear();
        components.flags.resize(components.runs.len(), false);
        // The bottom edge cuts through the presenter's torso, so only the top
        // and sides seed the background; background beside the shoulders
        // always reaches one of those.
        for y in 0..components.row_starts.len() - 1 {
            for index in components.row_starts[y]..components.row_starts[y + 1] {
                let run = components.runs[index];
                let root = components.roots[index] as usize;
                components.sizes[root] += run.len();
                components.flags[root] |= y == 0 || run.start == 0 || run.end as usize == width;
            }
        }
        for y in 0..components.row_starts.len() - 1 {
            for index in components.row_starts[y]..components.row_starts[y + 1] {
                let root = components.roots[index] as usize;
                if !components.flags[root] && components.sizes[root] <= max_area {
                    let run = components.runs[index];
                    mask[y * width..][run.start as usize..run.end as usize].fill(1.0);
                }
            }
        }
    }

    pub fn remove_weak_regions(&mut self, mask: &mut [f32]) {
        let threshold = (peak(mask) * 0.5).clamp(0.1, 0.5);
        let width = self.width;
        let components = &mut self.components;
        components.label_ge(mask, width, threshold);
        if components.runs.is_empty() {
            mask.fill(0.0);
            return;
        }
        let height = components.row_starts.len() - 1;
        components.sizes.clear();
        components.sizes.resize(components.runs.len(), 0);
        components.confident.clear();
        components.confident.resize(components.runs.len(), 0);
        for y in 0..height {
            let row = &mask[y * width..][..width];
            for index in components.row_starts[y]..components.row_starts[y + 1] {
                let run = components.runs[index];
                let root = components.roots[index] as usize;
                components.sizes[root] += run.len();
                components.confident[root] += row[run.start as usize..run.end as usize]
                    .iter()
                    .filter(|value| **value >= 0.9)
                    .count();
            }
        }
        // Regions are numbered in scan order of their first sample and the
        // last of equally large ones wins.
        let mut largest = 0;
        for (index, &root) in components.roots.iter().enumerate() {
            if root as usize == index && components.sizes[index] >= components.sizes[largest] {
                largest = index;
            }
        }
        components.flags.clear();
        components
            .flags
            .extend(components.roots.iter().enumerate().map(|(index, &root)| {
                root as usize == index && (index == largest || components.confident[index] >= 8)
            }));
        // Samples below the threshold survive within two samples of a kept
        // region, so painting each kept run grown by two marks them.
        self.near_subject.clear();
        self.near_subject.resize(mask.len(), false);
        for y in 0..height {
            for index in components.row_starts[y]..components.row_starts[y + 1] {
                if !components.flags[components.roots[index] as usize] {
                    continue;
                }
                let run = components.runs[index];
                let start = (run.start as usize).saturating_sub(2);
                let end = (run.end as usize + 2).min(width);
                for row in y.saturating_sub(2)..=(y + 2).min(height - 1) {
                    self.near_subject[row * width..][start..end].fill(true);
                }
            }
        }
        for y in 0..height {
            let row = &mut mask[y * width..][..width];
            let near_subject = &self.near_subject[y * width..][..width];
            let mut x = 0;
            for index in components.row_starts[y]..components.row_starts[y + 1] {
                let run = components.runs[index];
                let (start, end) = (run.start as usize, run.end as usize);
                clear_far_samples(&mut row[x..start], &near_subject[x..start]);
                if !components.flags[components.roots[index] as usize] {
                    row[start..end].fill(0.0);
                }
                x = end;
            }
            clear_far_samples(&mut row[x..], &near_subject[x..]);
        }
    }
}

/// The largest sample, in independent lanes so the comparisons pipeline.
/// Only the sign of a zero peak can differ from a sequential fold, and the
/// threshold clamps that away.
fn compute_frame_difference(frame: &[u8], previous: &[u8], out: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe { compute_frame_difference_avx2(frame, previous, out) };
            return;
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("neon") {
            unsafe { compute_frame_difference_neon(frame, previous, out) };
            return;
        }
    }
    compute_frame_difference_scalar(frame, previous, out);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn compute_frame_difference_avx2(frame: &[u8], previous: &[u8], out: &mut [u8]) {
    use std::arch::x86_64::{
        _mm_storel_epi64, _mm256_castsi256_si128, _mm256_loadu_si256, _mm256_max_epu8,
        _mm256_or_si256, _mm256_permute4x64_epi64, _mm256_setr_epi8, _mm256_shuffle_epi8,
        _mm256_srli_epi32, _mm256_subs_epu8,
    };

    let n = out.len().min(frame.len() / 4).min(previous.len() / 4);
    let pack = _mm256_setr_epi8(
        0, 4, 8, 12, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, 0, 4, 8, 12,
        -1, -1, -1, -1, -1, -1, -1, -1,
    );
    let mut i = 0;
    let f_ptr = frame.as_ptr();
    let p_ptr = previous.as_ptr();
    let o_ptr = out.as_mut_ptr();
    while i + 8 <= n {
        let cur = unsafe { _mm256_loadu_si256(f_ptr.add(i * 4).cast()) };
        let prev = unsafe { _mm256_loadu_si256(p_ptr.add(i * 4).cast()) };
        let diff = _mm256_or_si256(_mm256_subs_epu8(cur, prev), _mm256_subs_epu8(prev, cur));
        let rg = _mm256_max_epu8(diff, _mm256_srli_epi32::<8>(diff));
        let rgb = _mm256_max_epu8(rg, _mm256_srli_epi32::<16>(diff));
        let shuf = _mm256_shuffle_epi8(rgb, pack);
        let hi = _mm256_permute4x64_epi64::<0xEE>(shuf);
        let combined = _mm256_or_si256(shuf, hi);
        unsafe { _mm_storel_epi64(o_ptr.add(i).cast(), _mm256_castsi256_si128(combined)) };
        i += 8;
    }
    if i < n {
        compute_frame_difference_scalar(&frame[i * 4..], &previous[i * 4..], &mut out[i..n]);
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn compute_frame_difference_neon(frame: &[u8], previous: &[u8], out: &mut [u8]) {
    use std::arch::aarch64::{vabdq_u8, vld4q_u8, vmaxq_u8, vst1q_u8};

    let n = out.len().min(frame.len() / 4).min(previous.len() / 4);
    let mut i = 0;
    let f_ptr = frame.as_ptr();
    let p_ptr = previous.as_ptr();
    let o_ptr = out.as_mut_ptr();
    while i + 16 <= n {
        let cur = unsafe { vld4q_u8(f_ptr.add(i * 4)) };
        let prev = unsafe { vld4q_u8(p_ptr.add(i * 4)) };
        let dr = vabdq_u8(cur.0, prev.0);
        let dg = vabdq_u8(cur.1, prev.1);
        let db = vabdq_u8(cur.2, prev.2);
        let m = vmaxq_u8(vmaxq_u8(dr, dg), db);
        unsafe { vst1q_u8(o_ptr.add(i), m) };
        i += 16;
    }
    if i < n {
        compute_frame_difference_scalar(&frame[i * 4..], &previous[i * 4..], &mut out[i..n]);
    }
}

fn compute_frame_difference_scalar(frame: &[u8], previous: &[u8], out: &mut [u8]) {
    for ((difference, current), prev) in out
        .iter_mut()
        .zip(frame.as_chunks::<4>().0)
        .zip(previous.as_chunks::<4>().0)
    {
        *difference = current[0]
            .abs_diff(prev[0])
            .max(current[1].abs_diff(prev[1]))
            .max(current[2].abs_diff(prev[2]));
    }
}

fn dilate_rows_max3(src: &[u8], dst: &mut [u8], width: usize) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe { dilate_rows_max3_avx2(src, dst, width) };
            return;
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("neon") {
            unsafe { dilate_rows_max3_neon(src, dst, width) };
            return;
        }
    }
    dilate_rows_max3_scalar(src, dst, width);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dilate_rows_max3_avx2(src: &[u8], dst: &mut [u8], width: usize) {
    use std::arch::x86_64::{_mm256_loadu_si256, _mm256_max_epu8, _mm256_storeu_si256};

    for (row, output) in src.chunks_exact(width).zip(dst.chunks_exact_mut(width)) {
        output[0] = row[0].max(row[1.min(width - 1)]);
        if width >= 3 {
            let r_ptr = row.as_ptr();
            let o_ptr = output.as_mut_ptr();
            let mut x = 1usize;
            let limit = width - 1;
            while x + 32 <= limit {
                let left = unsafe { _mm256_loadu_si256(r_ptr.add(x - 1).cast()) };
                let mid = unsafe { _mm256_loadu_si256(r_ptr.add(x).cast()) };
                let right = unsafe { _mm256_loadu_si256(r_ptr.add(x + 1).cast()) };
                let m = _mm256_max_epu8(_mm256_max_epu8(left, mid), right);
                unsafe { _mm256_storeu_si256(o_ptr.add(x).cast(), m) };
                x += 32;
            }
            for (out_px, window) in output[x..limit].iter_mut().zip(row[x - 1..].windows(3)) {
                *out_px = window[0].max(window[1]).max(window[2]);
            }
        }
        output[width - 1] = row[width.saturating_sub(2)].max(row[width - 1]);
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn dilate_rows_max3_neon(src: &[u8], dst: &mut [u8], width: usize) {
    use std::arch::aarch64::{vld1q_u8, vmaxq_u8, vst1q_u8};

    for (row, output) in src.chunks_exact(width).zip(dst.chunks_exact_mut(width)) {
        output[0] = row[0].max(row[1.min(width - 1)]);
        if width >= 3 {
            let r_ptr = row.as_ptr();
            let o_ptr = output.as_mut_ptr();
            let mut x = 1usize;
            let limit = width - 1;
            while x + 16 <= limit {
                let left = unsafe { vld1q_u8(r_ptr.add(x - 1)) };
                let mid = unsafe { vld1q_u8(r_ptr.add(x)) };
                let right = unsafe { vld1q_u8(r_ptr.add(x + 1)) };
                let m = vmaxq_u8(vmaxq_u8(left, mid), right);
                unsafe { vst1q_u8(o_ptr.add(x), m) };
                x += 16;
            }
            for (out_px, window) in output[x..limit].iter_mut().zip(row[x - 1..].windows(3)) {
                *out_px = window[0].max(window[1]).max(window[2]);
            }
        }
        output[width - 1] = row[width.saturating_sub(2)].max(row[width - 1]);
    }
}

fn dilate_rows_max3_scalar(src: &[u8], dst: &mut [u8], width: usize) {
    for (row, output) in src.chunks_exact(width).zip(dst.chunks_exact_mut(width)) {
        output[0] = row[0].max(row[1.min(width - 1)]);
        for (output, window) in output[1..].iter_mut().zip(row.windows(3)) {
            *output = window[0].max(window[1]).max(window[2]);
        }
        output[width - 1] = row[width.saturating_sub(2)].max(row[width - 1]);
    }
}

fn smooth_row_with_motion(
    above: &[u8],
    current: &[u8],
    below: &[u8],
    history: &mut [u8],
    mask: &mut [f32],
    previous: &[f32],
    alpha_lut: &[f32; 256],
) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe {
                smooth_row_with_motion_avx2(
                    above, current, below, history, mask, previous, alpha_lut,
                );
            }
            return;
        }
    }
    smooth_row_with_motion_scalar(above, current, below, history, mask, previous, alpha_lut);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn smooth_row_with_motion_avx2(
    above: &[u8],
    current: &[u8],
    below: &[u8],
    history: &mut [u8],
    mask: &mut [f32],
    previous: &[f32],
    alpha_lut: &[f32; 256],
) {
    use std::arch::x86_64::{
        _mm_add_epi16, _mm_cvtepu8_epi16, _mm_loadl_epi64, _mm_max_epu8, _mm_packus_epi16,
        _mm_slli_epi16, _mm_srli_epi16, _mm_storel_epi64, _mm256_add_ps, _mm256_cvtepu8_epi32,
        _mm256_i32gather_ps, _mm256_loadu_ps, _mm256_max_ps, _mm256_min_ps, _mm256_mul_ps,
        _mm256_set1_ps, _mm256_setzero_ps, _mm256_storeu_ps, _mm256_sub_ps,
    };

    let width = mask.len();
    let zero = _mm256_setzero_ps();
    let one = _mm256_set1_ps(1.0);
    let lut_ptr = alpha_lut.as_ptr();
    let mut x = 0usize;
    while x + 8 <= width {
        let h8 = unsafe { _mm_loadl_epi64(history.as_ptr().add(x).cast()) };
        let h16 = _mm_cvtepu8_epi16(h8);
        let dec16 = _mm_srli_epi16::<2>(_mm_add_epi16(h16, _mm_slli_epi16::<1>(h16)));
        let dec8 = _mm_packus_epi16(dec16, dec16);
        let a8 = unsafe { _mm_loadl_epi64(above.as_ptr().add(x).cast()) };
        let c8 = unsafe { _mm_loadl_epi64(current.as_ptr().add(x).cast()) };
        let b8 = unsafe { _mm_loadl_epi64(below.as_ptr().add(x).cast()) };
        let m8 = _mm_max_epu8(_mm_max_epu8(_mm_max_epu8(dec8, a8), c8), b8);
        unsafe { _mm_storel_epi64(history.as_mut_ptr().add(x).cast(), m8) };

        let m32 = _mm256_cvtepu8_epi32(m8);
        let alpha = unsafe { _mm256_i32gather_ps::<4>(lut_ptr, m32) };
        let prev = unsafe { _mm256_loadu_ps(previous.as_ptr().add(x)) };
        let next = unsafe { _mm256_loadu_ps(mask.as_ptr().add(x)) };
        let blended = _mm256_add_ps(prev, _mm256_mul_ps(_mm256_sub_ps(next, prev), alpha));
        let clamped = _mm256_min_ps(one, _mm256_max_ps(zero, blended));
        unsafe { _mm256_storeu_ps(mask.as_mut_ptr().add(x), clamped) };
        x += 8;
    }
    if x < width {
        smooth_row_with_motion_scalar(
            &above[x..],
            &current[x..],
            &below[x..],
            &mut history[x..],
            &mut mask[x..],
            &previous[x..],
            alpha_lut,
        );
    }
}

fn smooth_row_with_motion_scalar(
    above: &[u8],
    current: &[u8],
    below: &[u8],
    history: &mut [u8],
    mask: &mut [f32],
    previous: &[f32],
    alpha_lut: &[f32; 256],
) {
    for (((((hist, value), &prev), &ab), &cur), &bel) in history
        .iter_mut()
        .zip(mask.iter_mut())
        .zip(previous)
        .zip(above)
        .zip(current)
        .zip(below)
    {
        let decayed = (u16::from(*hist) * 3 / 4) as u8;
        let motion = decayed.max(ab).max(cur).max(bel);
        *hist = motion;
        let alpha = alpha_lut[usize::from(motion)];
        *value = (prev + (*value - prev) * alpha).clamp(0.0, 1.0);
    }
}

fn peak(mask: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            return unsafe { peak_avx2(mask) };
        }
    }
    let mut lanes = [0.0_f32; 16];
    let chunks = mask.chunks_exact(lanes.len());
    let tail = chunks.remainder();
    for chunk in chunks {
        for (lane, &value) in lanes.iter_mut().zip(chunk) {
            *lane = lane.max(value);
        }
    }
    lanes
        .into_iter()
        .chain(tail.iter().copied())
        .fold(0.0, f32::max)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn peak_avx2(mask: &[f32]) -> f32 {
    use std::arch::x86_64::{_mm256_loadu_ps, _mm256_max_ps, _mm256_setzero_ps, _mm256_storeu_ps};

    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let ptr = mask.as_ptr();
    let mut i = 0usize;
    let n = mask.len();
    while i + 16 <= n {
        let v0 = unsafe { _mm256_loadu_ps(ptr.add(i)) };
        let v1 = unsafe { _mm256_loadu_ps(ptr.add(i + 8)) };
        acc0 = _mm256_max_ps(v0, acc0);
        acc1 = _mm256_max_ps(v1, acc1);
        i += 16;
    }
    let acc = _mm256_max_ps(acc0, acc1);
    let mut lanes = [0.0_f32; 8];
    unsafe { _mm256_storeu_ps(lanes.as_mut_ptr(), acc) };
    lanes
        .into_iter()
        .chain(mask[i..].iter().copied())
        .fold(0.0, f32::max)
}

fn clear_far_samples(values: &mut [f32], near_subject: &[bool]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe { clear_far_samples_avx2(values, near_subject) };
            return;
        }
    }
    clear_far_samples_scalar(values, near_subject);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn clear_far_samples_avx2(values: &mut [f32], near_subject: &[bool]) {
    use std::arch::x86_64::{
        _CMP_GT_OQ, _mm_loadl_epi64, _mm256_and_ps, _mm256_castsi256_ps, _mm256_cmp_ps,
        _mm256_cmpeq_epi32, _mm256_cvtepu8_epi32, _mm256_loadu_ps, _mm256_set1_epi32,
        _mm256_setzero_ps, _mm256_storeu_ps,
    };

    let n = values.len().min(near_subject.len());
    let zero = _mm256_setzero_ps();
    let ones = _mm256_set1_epi32(1);
    let mut i = 0usize;
    let v_ptr = values.as_mut_ptr();
    let n_ptr = near_subject.as_ptr().cast::<u8>();
    while i + 8 <= n {
        let v = unsafe { _mm256_loadu_ps(v_ptr.add(i)) };
        let b8 = unsafe { _mm_loadl_epi64(n_ptr.add(i).cast()) };
        let b32 = _mm256_cvtepu8_epi32(b8);
        let near_mask = _mm256_castsi256_ps(_mm256_cmpeq_epi32(b32, ones));
        let pos_mask = _mm256_cmp_ps::<_CMP_GT_OQ>(v, zero);
        let keep = _mm256_and_ps(near_mask, pos_mask);
        unsafe { _mm256_storeu_ps(v_ptr.add(i), _mm256_and_ps(v, keep)) };
        i += 8;
    }
    if i < n {
        clear_far_samples_scalar(&mut values[i..n], &near_subject[i..n]);
    }
}

fn clear_far_samples_scalar(values: &mut [f32], near_subject: &[bool]) {
    for (value, &near) in values.iter_mut().zip(near_subject) {
        if !(near && *value > 0.0) {
            *value = 0.0;
        }
    }
}

/// 4-connected regions of the samples matching a predicate, found as
/// horizontal runs joined across rows with union-find. A run's root is the
/// region's first run in scan order.
#[derive(Default)]
struct Components {
    runs: Vec<Run>,
    row_starts: Vec<usize>,
    roots: Vec<u32>,
    sizes: Vec<usize>,
    confident: Vec<usize>,
    flags: Vec<bool>,
}

#[derive(Clone, Copy)]
struct Run {
    start: u32,
    end: u32,
}

impl Run {
    fn len(self) -> usize {
        (self.end - self.start) as usize
    }
}

impl Components {
    fn label_ge(&mut self, mask: &[f32], width: usize, threshold: f32) {
        #[cfg(target_arch = "x86_64")]
        {
            if std::arch::is_x86_feature_detected!("avx2") {
                unsafe { self.label_avx2::<true>(mask, width, threshold) };
                return;
            }
        }
        self.label(mask, width, |value| value >= threshold);
    }

    #[cfg(any(target_os = "macos", test))]
    fn label_lt(&mut self, mask: &[f32], width: usize, threshold: f32) {
        #[cfg(target_arch = "x86_64")]
        {
            if std::arch::is_x86_feature_detected!("avx2") {
                unsafe { self.label_avx2::<false>(mask, width, threshold) };
                return;
            }
        }
        self.label(mask, width, |value| value < threshold);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn label_avx2<const GE: bool>(&mut self, mask: &[f32], width: usize, threshold: f32) {
        use std::arch::x86_64::{
            _CMP_GE_OQ, _CMP_LT_OQ, _mm256_cmp_ps, _mm256_loadu_ps, _mm256_movemask_ps,
            _mm256_set1_ps,
        };

        self.runs.clear();
        self.row_starts.clear();
        self.roots.clear();
        let thresh = _mm256_set1_ps(threshold);
        let mut previous_row = 0;
        for row in mask.chunks_exact(width) {
            let row_start = self.runs.len();
            self.row_starts.push(row_start);
            let r_ptr = row.as_ptr();
            let mut x = 0usize;
            let mut in_run = false;
            let mut run_start = 0usize;
            while x + 8 <= width {
                let v = unsafe { _mm256_loadu_ps(r_ptr.add(x)) };
                let cmp = if GE {
                    _mm256_cmp_ps::<_CMP_GE_OQ>(v, thresh)
                } else {
                    _mm256_cmp_ps::<_CMP_LT_OQ>(v, thresh)
                };
                let bits = _mm256_movemask_ps(cmp) as u32;
                if bits == 0 {
                    if in_run {
                        self.roots.push(self.runs.len() as u32);
                        self.runs.push(Run {
                            start: run_start as u32,
                            end: x as u32,
                        });
                        in_run = false;
                    }
                    x += 8;
                    continue;
                }
                if bits == 0xFF {
                    if !in_run {
                        run_start = x;
                        in_run = true;
                    }
                    x += 8;
                    continue;
                }
                let mut b = bits;
                for lane in 0..8 {
                    let hit = (b & 1) != 0;
                    b >>= 1;
                    if hit {
                        if !in_run {
                            run_start = x + lane;
                            in_run = true;
                        }
                    } else if in_run {
                        self.roots.push(self.runs.len() as u32);
                        self.runs.push(Run {
                            start: run_start as u32,
                            end: (x + lane) as u32,
                        });
                        in_run = false;
                    }
                }
                x += 8;
            }
            while x < width {
                let hit = if GE {
                    row[x] >= threshold
                } else {
                    row[x] < threshold
                };
                if hit {
                    if !in_run {
                        run_start = x;
                        in_run = true;
                    }
                } else if in_run {
                    self.roots.push(self.runs.len() as u32);
                    self.runs.push(Run {
                        start: run_start as u32,
                        end: x as u32,
                    });
                    in_run = false;
                }
                x += 1;
            }
            if in_run {
                self.roots.push(self.runs.len() as u32);
                self.runs.push(Run {
                    start: run_start as u32,
                    end: width as u32,
                });
            }
            self.link_row_runs(previous_row, row_start);
            previous_row = row_start;
        }
        self.row_starts.push(self.runs.len());
        for index in 0..self.roots.len() {
            self.roots[index] = self.roots[self.roots[index] as usize];
        }
    }

    fn link_row_runs(&mut self, previous_row: usize, row_start: usize) {
        let (mut above, mut below) = (previous_row, row_start);
        while above < row_start && below < self.runs.len() {
            let (upper, lower) = (self.runs[above], self.runs[below]);
            if upper.start < lower.end && lower.start < upper.end {
                self.union(above, below);
            }
            if upper.end < lower.end {
                above += 1;
            } else {
                below += 1;
            }
        }
    }

    fn label(&mut self, mask: &[f32], width: usize, matches: impl Fn(f32) -> bool) {
        self.runs.clear();
        self.row_starts.clear();
        self.roots.clear();
        let mut previous_row = 0;
        for row in mask.chunks_exact(width) {
            let row_start = self.runs.len();
            self.row_starts.push(row_start);
            let mut x = 0;
            while x < width {
                if !matches(row[x]) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < width && matches(row[x]) {
                    x += 1;
                }
                self.roots.push(self.runs.len() as u32);
                self.runs.push(Run {
                    start: start as u32,
                    end: x as u32,
                });
            }
            self.link_row_runs(previous_row, row_start);
            previous_row = row_start;
        }
        self.row_starts.push(self.runs.len());
        // Every run points at an earlier or equal run, so one forward pass
        // resolves them all to their region's root.
        for index in 0..self.roots.len() {
            self.roots[index] = self.roots[self.roots[index] as usize];
        }
    }

    fn find(&mut self, mut index: usize) -> usize {
        while self.roots[index] as usize != index {
            let parent = self.roots[index] as usize;
            self.roots[index] = self.roots[parent];
            index = parent;
        }
        index
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        let (root, child) = if a < b { (a, b) } else { (b, a) };
        self.roots[child] = root as u32;
    }
}

#[cfg(test)]
pub fn smooth_mask_value(previous: f32, next: f32, image_motion: f32) -> f32 {
    let alpha = smooth_alpha(image_motion);
    (previous + (next - previous) * alpha).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stationary_image_noise_is_smoothed_without_delaying_motion() {
        assert!((smooth_mask_value(0.8, 0.2, 0.0) - 0.692).abs() < 0.001);
        assert!(smooth_mask_value(0.0, 1.0, 0.3) >= 0.89);
        assert!(smooth_mask_value(1.0, 0.0, 0.3) <= 0.11);
    }

    #[test]
    fn weak_background_islands_are_removed_without_removing_detached_hands() {
        let mut refiner = MaskRefiner::new(32, 32);
        let mut mask = vec![0.0; 1024];
        for y in 8..30 {
            for x in 5..15 {
                mask[y * 32 + x] = 1.0;
            }
        }
        for y in 20..24 {
            for x in 24..28 {
                mask[y * 32 + x] = 0.7;
            }
        }
        for y in 2..5 {
            for x in 20..24 {
                mask[y * 32 + x] = 1.0;
            }
        }
        refiner.remove_weak_regions(&mut mask);
        assert_eq!(mask[22 * 32 + 25], 0.0);
        assert_eq!(mask[3 * 32 + 21], 1.0);
        assert_eq!(mask[20 * 32 + 10], 1.0);
    }

    #[test]
    fn enclosed_dips_are_filled_but_open_and_large_gaps_are_kept() {
        let mut refiner = MaskRefiner::new(40, 40);
        let mut mask = vec![0.0; 1600];
        for y in 10..40 {
            for x in 5..35 {
                mask[y * 40 + x] = 1.0;
            }
        }
        // A logo-sized dip, one touching the bottom edge, a large enclosed
        // gap and a notch open to the background.
        for y in 20..23 {
            for x in 10..13 {
                mask[y * 40 + x] = 0.5;
            }
        }
        for y in 25..35 {
            for x in 20..32 {
                mask[y * 40 + x] = 0.0;
            }
        }
        for y in 10..15 {
            mask[y * 40 + 18] = 0.2;
        }
        for x in 26..29 {
            mask[38 * 40 + x] = 0.0;
            mask[39 * 40 + x] = 0.0;
        }
        refiner.fill_holes(&mut mask, 20);
        assert_eq!(mask[21 * 40 + 11], 1.0);
        assert_eq!(mask[30 * 40 + 25], 0.0);
        assert_eq!(mask[12 * 40 + 18], 0.2);
        assert_eq!(mask[39 * 40 + 27], 1.0);
    }

    #[test]
    fn a_small_or_low_confidence_primary_subject_is_preserved() {
        let mut refiner = MaskRefiner::new(8, 8);
        let mut mask = vec![0.0; 64];
        mask[18] = 0.3;
        mask[19] = 0.2;
        refiner.remove_weak_regions(&mut mask);
        assert_eq!(mask[18], 0.3);
        assert_eq!(mask[19], 0.2);
    }

    #[test]
    fn recent_motion_stays_responsive_when_the_image_stops_moving() {
        let mut refiner = MaskRefiner::new(4, 4);
        let mut frame = vec![255; 64];
        let frame_pointer = frame.as_ptr();
        let previous_pointer = refiner.previous_frame.as_ptr();
        let mut mask = vec![1.0; 16];
        refiner.refine(&mut mask, &[0.0; 16], &mut frame, true);
        assert!(mask.iter().all(|value| *value >= 0.89));
        assert_eq!(refiner.previous_frame.as_ptr(), frame_pointer);
        assert_eq!(frame.as_ptr(), previous_pointer);
        let previous = mask.clone();
        mask.fill(0.0);
        frame.fill(255);
        refiner.refine(&mut mask, &previous, &mut frame, true);
        assert!(mask.iter().all(|value| *value < 0.1));
        assert_eq!(refiner.previous_frame.as_ptr(), previous_pointer);
        assert_eq!(frame.as_ptr(), frame_pointer);
    }

    mod reference {
        pub struct Reference {
            width: usize,
            previous_frame: Vec<u8>,
            frame_difference: Vec<u8>,
            row_motion: Vec<u8>,
            pub(super) motion_history: Vec<u8>,
            labels: Vec<usize>,
            queue: Vec<usize>,
            regions: Vec<(usize, usize)>,
        }

        impl Reference {
            pub fn new(width: usize, height: usize) -> Self {
                Self {
                    width,
                    previous_frame: vec![0; width * height * 4],
                    frame_difference: vec![0; width * height],
                    row_motion: vec![0; width * height],
                    motion_history: vec![0; width * height],
                    labels: vec![0; width * height],
                    queue: Vec::with_capacity(width * height),
                    regions: Vec::with_capacity(128),
                }
            }

            pub fn refine(
                &mut self,
                mask: &mut [f32],
                previous: &[f32],
                frame: &mut Vec<u8>,
                initialized: bool,
            ) {
                self.remove_weak_regions(mask);
                if initialized {
                    for ((difference, current), previous) in self
                        .frame_difference
                        .iter_mut()
                        .zip(frame.chunks_exact(4))
                        .zip(self.previous_frame.chunks_exact(4))
                    {
                        *difference = current[0]
                            .abs_diff(previous[0])
                            .max(current[1].abs_diff(previous[1]))
                            .max(current[2].abs_diff(previous[2]));
                    }
                    let width = self.width;
                    for (row, output) in self
                        .frame_difference
                        .chunks_exact(width)
                        .zip(self.row_motion.chunks_exact_mut(width))
                    {
                        for x in 0..width {
                            output[x] = row[x.saturating_sub(1)]
                                .max(row[x])
                                .max(row[(x + 1).min(width - 1)]);
                        }
                    }
                    let height = mask.len() / width;
                    for y in 0..height {
                        let above = &self.row_motion[y.saturating_sub(1) * width..][..width];
                        let current = &self.row_motion[y * width..][..width];
                        let below = &self.row_motion[(y + 1).min(height - 1) * width..][..width];
                        let start = y * width;
                        for x in 0..width {
                            let index = start + x;
                            let decayed = (u16::from(self.motion_history[index]) * 3 / 4) as u8;
                            let motion = decayed.max(above[x]).max(current[x]).max(below[x]);
                            self.motion_history[index] = motion;
                            mask[index] =
                                smooth(previous[index], mask[index], f32::from(motion) / 255.0);
                        }
                    }
                } else {
                    self.motion_history.fill(0);
                }
                std::mem::swap(&mut self.previous_frame, frame);
            }

            pub fn fill_holes(&mut self, mask: &mut [f32], max_area: usize) {
                const SOLID: f32 = 0.9;
                self.labels.fill(0);
                self.queue.clear();
                let height = mask.len() / self.width;
                let top = 0..self.width;
                let sides =
                    (1..height).flat_map(|y| [y * self.width, y * self.width + self.width - 1]);
                for index in top.chain(sides) {
                    if mask[index] < SOLID && self.labels[index] == 0 {
                        self.labels[index] = 1;
                        self.queue.push(index);
                    }
                }
                self.flood(mask, SOLID, 1);
                for start in 0..mask.len() {
                    if mask[start] >= SOLID || self.labels[start] != 0 {
                        continue;
                    }
                    self.labels[start] = 2;
                    self.queue.clear();
                    self.queue.push(start);
                    self.flood(mask, SOLID, 2);
                    if self.queue.len() <= max_area {
                        for &index in &self.queue {
                            mask[index] = 1.0;
                        }
                    }
                }
            }

            fn flood(&mut self, mask: &[f32], limit: f32, label: usize) {
                let mut cursor = 0;
                while cursor < self.queue.len() {
                    let index = self.queue[cursor];
                    cursor += 1;
                    let x = index % self.width;
                    let neighbors = [
                        (x > 0).then(|| index - 1),
                        (x + 1 < self.width).then_some(index + 1),
                        index.checked_sub(self.width),
                        (index + self.width < mask.len()).then_some(index + self.width),
                    ];
                    for neighbor in neighbors.into_iter().flatten() {
                        if self.labels[neighbor] == 0 && mask[neighbor] < limit {
                            self.labels[neighbor] = label;
                            self.queue.push(neighbor);
                        }
                    }
                }
            }

            pub fn remove_weak_regions(&mut self, mask: &mut [f32]) {
                self.labels.fill(0);
                self.regions.clear();
                self.regions.push((0, 0));
                let threshold =
                    (mask.iter().copied().fold(0.0_f32, f32::max) * 0.5).clamp(0.1, 0.5);
                for (start, &value) in mask.iter().enumerate() {
                    if value < threshold || self.labels[start] != 0 {
                        continue;
                    }
                    let label = self.regions.len();
                    self.labels[start] = label;
                    self.queue.clear();
                    self.queue.push(start);
                    let mut cursor = 0;
                    let mut confident = 0;
                    while cursor < self.queue.len() {
                        let index = self.queue[cursor];
                        cursor += 1;
                        confident += usize::from(mask[index] >= 0.9);
                        let x = index % self.width;
                        let neighbors = [
                            (x > 0).then(|| index - 1),
                            (x + 1 < self.width).then_some(index + 1),
                            index.checked_sub(self.width),
                            (index + self.width < mask.len()).then_some(index + self.width),
                        ];
                        for neighbor in neighbors.into_iter().flatten() {
                            if self.labels[neighbor] == 0 && mask[neighbor] >= threshold {
                                self.labels[neighbor] = label;
                                self.queue.push(neighbor);
                            }
                        }
                    }
                    self.regions.push((self.queue.len(), confident));
                }
                let largest = self
                    .regions
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, region)| region.0)
                    .map_or(0, |(label, _)| label);
                if largest == 0 {
                    mask.fill(0.0);
                    return;
                }
                for (index, value) in mask.iter_mut().enumerate() {
                    let label = self.labels[index];
                    let x = index % self.width;
                    let y = index / self.width;
                    let near_subject = label == 0
                        && *value > 0.0
                        && (y.saturating_sub(2)..=(y + 2).min(self.labels.len() / self.width - 1))
                            .any(|row| {
                                (x.saturating_sub(2)..=(x + 2).min(self.width - 1)).any(|col| {
                                    let label = self.labels[row * self.width + col];
                                    label == largest || self.regions[label].1 >= 8
                                })
                            });
                    if label != largest && self.regions[label].1 < 8 && !near_subject {
                        *value = 0.0;
                    }
                }
            }
        }

        fn smooth(previous: f32, next: f32, image_motion: f32) -> f32 {
            let motion = ((image_motion - 0.01) / 0.06).clamp(0.0, 1.0);
            let alpha = 0.18 + motion * 0.72;
            (previous + (next - previous) * alpha).clamp(0.0, 1.0)
        }
    }

    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }

        fn below(&mut self, limit: usize) -> usize {
            self.next() as usize % limit.max(1)
        }

        fn sample(&mut self) -> f32 {
            const EDGES: [f32; 10] = [0.0, -0.0, 0.05, 0.1, 0.3, 0.5, 0.89, 0.9, 0.95, 1.0];
            if self.next() % 2 == 0 {
                EDGES[self.below(EDGES.len())]
            } else {
                self.next() as f32 / u32::MAX as f32
            }
        }
    }

    /// Blobs of every confidence over a noisy floor: holes, islands,
    /// touching and diagonal regions, ties and edge contact.
    fn random_mask(random: &mut Random, width: usize, height: usize) -> Vec<f32> {
        let floor = random.sample() * 0.2;
        let mut mask: Vec<f32> = (0..width * height)
            .map(|_| {
                if random.below(4) == 0 {
                    random.sample() * floor
                } else {
                    0.0
                }
            })
            .collect();
        for _ in 0..random.below(24) {
            let (x, y) = (random.below(width), random.below(height));
            let (w, h) = (1 + random.below(width / 2), 1 + random.below(height / 2));
            let value = random.sample();
            let noisy = random.below(3) == 0;
            for row in y..(y + h).min(height) {
                for col in x..(x + w).min(width) {
                    mask[row * width + col] = if noisy && random.below(5) == 0 {
                        random.sample()
                    } else {
                        value
                    };
                }
            }
        }
        mask
    }

    fn bits(mask: &[f32]) -> Vec<u32> {
        mask.iter().map(|value| value.to_bits()).collect()
    }

    #[test]
    fn run_regions_match_the_breadth_first_reference_bit_for_bit() {
        let mut random = Random(0x5eed);
        for case in 0..3000 {
            let width = 1 + random.below(if case % 10 == 0 { 4 } else { 48 });
            let height = 1 + random.below(if case % 10 == 1 { 4 } else { 40 });
            let mask = random_mask(&mut random, width, height);
            let max_area = random.below(width * height / 4 + 2);

            let mut expected = mask.clone();
            reference::Reference::new(width, height).fill_holes(&mut expected, max_area);
            let mut actual = mask.clone();
            MaskRefiner::new(width, height).fill_holes(&mut actual, max_area);
            assert_eq!(bits(&expected), bits(&actual), "fill_holes case {case}");

            let mut expected = mask.clone();
            reference::Reference::new(width, height).remove_weak_regions(&mut expected);
            let mut actual = mask;
            MaskRefiner::new(width, height).remove_weak_regions(&mut actual);
            assert_eq!(
                bits(&expected),
                bits(&actual),
                "remove_weak_regions case {case}"
            );
        }
    }

    #[test]
    fn refinement_sequences_match_the_reference_bit_for_bit() {
        let mut random = Random(0xca5e);
        for case in 0..200 {
            let width = 1 + random.below(40);
            let height = 1 + random.below(30);
            let mut expected_refiner = reference::Reference::new(width, height);
            let mut actual_refiner = MaskRefiner::new(width, height);
            let mut previous = Vec::new();
            for step in 0..12 {
                let mask = random_mask(&mut random, width, height);
                let frame: Vec<u8> = (0..width * height * 4)
                    .map(|_| random.next() as u8)
                    .collect();
                let initialized = step > 0 && random.below(6) != 0;
                if !initialized {
                    previous = vec![0.0; width * height];
                }
                let max_area = random.below(width * height / 8 + 2);

                let (mut expected, mut expected_frame) = (mask.clone(), frame.clone());
                expected_refiner.fill_holes(&mut expected, max_area);
                expected_refiner.refine(&mut expected, &previous, &mut expected_frame, initialized);
                let (mut actual, mut actual_frame) = (mask, frame);
                actual_refiner.fill_holes(&mut actual, max_area);
                actual_refiner.refine(&mut actual, &previous, &mut actual_frame, initialized);

                assert_eq!(bits(&expected), bits(&actual), "case {case} step {step}");
                assert_eq!(expected_frame, actual_frame);
                assert_eq!(
                    expected_refiner.motion_history, actual_refiner.motion_history,
                    "history case {case} step {step}"
                );
                previous = actual;
            }
        }
    }

    #[test]
    fn low_motion_wide_rows_and_decaying_history_match_reference_bit_for_bit() {
        let (width, height) = (27, 5);
        let n = width * height;
        let mut expected_refiner = reference::Reference::new(width, height);
        let mut actual_refiner = MaskRefiner::new(width, height);

        let base_frame = vec![120u8; n * 4];
        let mut prev_mask = vec![0.85_f32; n];
        let mut init_expected = base_frame.clone();
        let mut init_actual = base_frame.clone();
        let mut expected_init_mask = prev_mask.clone();
        expected_refiner.refine(&mut expected_init_mask, &[], &mut init_expected, false);
        actual_refiner.refine(&mut prev_mask, &[], &mut init_actual, false);
        assert_eq!(bits(&expected_init_mask), bits(&prev_mask));

        // Step 1: small frame changes spanning 0..=18 across wide (>8 px) rows
        // so every low-motion LUT entry in the ramp is exercised by the 8-wide path.
        // Subsequent steps hold the image still (and then apply tiny 1..=4 nudges)
        // so motion_history decays through (h * 3) / 4 all the way down.
        let mut current_frame = base_frame;
        for step in 0..14 {
            if step == 0 {
                for y in 0..height {
                    for x in 0..width {
                        let delta = ((x + y * 3) % 19) as u8;
                        let px = (y * width + x) * 4;
                        current_frame[px] = 120u8.wrapping_add(delta);
                        current_frame[px + 1] = 120u8.wrapping_sub(delta / 2);
                        current_frame[px + 2] = 120;
                    }
                }
            } else if step == 7 {
                for (i, px) in current_frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    px[2] = px[2].wrapping_add((i % 5) as u8);
                }
            }

            let mask: Vec<f32> = (0..n)
                .map(|i| if (i + step) % 3 == 0 { 0.95 } else { 0.25 })
                .collect();
            let (mut expected, mut expected_frame) = (mask.clone(), current_frame.clone());
            let (mut actual, mut actual_frame) = (mask, current_frame.clone());
            expected_refiner.refine(&mut expected, &prev_mask, &mut expected_frame, true);
            actual_refiner.refine(&mut actual, &prev_mask, &mut actual_frame, true);

            assert_eq!(
                bits(&expected),
                bits(&actual),
                "low-motion mask step {step}"
            );
            assert_eq!(
                expected_refiner.motion_history, actual_refiner.motion_history,
                "low-motion history step {step}"
            );
            prev_mask = actual;
        }

        // Direct exhaustive check of all 256 motion and decaying-history byte values
        // through smooth_row_with_motion (32 full 8-pixel AVX2 chunks).
        let above: Vec<u8> = (0..=255u8).collect();
        let current = vec![0u8; 256];
        let below = vec![0u8; 256];
        let mut expected_history: Vec<u8> = (0..=255u8).rev().collect();
        let mut actual_history = expected_history.clone();
        let previous: Vec<f32> = (0..256).map(|i| i as f32 / 255.0).collect();
        let mut expected_mask: Vec<f32> = (0..256).map(|i| 1.0 - i as f32 / 255.0).collect();
        let mut actual_mask = expected_mask.clone();

        for i in 0..256 {
            let decayed = (u16::from(expected_history[i]) * 3 / 4) as u8;
            let motion = decayed.max(above[i]).max(current[i]).max(below[i]);
            expected_history[i] = motion;
            expected_mask[i] =
                smooth_mask_value(previous[i], expected_mask[i], f32::from(motion) / 255.0);
        }
        smooth_row_with_motion(
            &above,
            &current,
            &below,
            &mut actual_history,
            &mut actual_mask,
            &previous,
            &ALPHA_LUT,
        );
        assert_eq!(expected_history, actual_history);
        assert_eq!(bits(&expected_mask), bits(&actual_mask));
    }

    #[test]
    fn smooth_row_with_motion_preserves_nan() {
        let above = [0u8; 16];
        let current = [5u8; 16];
        let below = [0u8; 16];
        let mut history = [0u8; 16];
        let mut previous = [0.4_f32; 16];
        let mut mask = [0.8_f32; 16];
        mask[2] = f32::NAN;
        previous[5] = f32::NAN;
        mask[11] = f32::NAN;

        let expected: Vec<f32> = (0..16)
            .map(|i| smooth_mask_value(previous[i], mask[i], f32::from(current[i]) / 255.0))
            .collect();

        smooth_row_with_motion(
            &above,
            &current,
            &below,
            &mut history,
            &mut mask,
            &previous,
            &ALPHA_LUT,
        );

        for (i, (&got, &want)) in mask.iter().zip(&expected).enumerate() {
            if want.is_nan() {
                assert!(got.is_nan(), "lane {i} should preserve NaN, got {got}");
            } else {
                assert_eq!(got.to_bits(), want.to_bits(), "lane {i}");
            }
        }
    }

    #[test]
    #[ignore = "benchmark"]
    fn mask_refiner_benchmark() {
        for (width, height, iters) in [(256usize, 256usize, 400usize), (640, 360, 200)] {
            let mut rng = Random(0x1234_5678_9abc_def0);
            let n = width * height;
            let mut base_mask = vec![0.0_f32; n];
            let (cx, cy) = (width as f32 * 0.5, height as f32 * 0.6);
            let (rx, ry) = (width as f32 * 0.25, height as f32 * 0.38);
            for y in 0..height {
                for x in 0..width {
                    let dx = (x as f32 - cx) / rx;
                    let dy = (y as f32 - cy) / ry;
                    let d = dx * dx + dy * dy;
                    base_mask[y * width + x] = if d < 0.85 {
                        0.98
                    } else if d < 1.05 {
                        ((1.05 - d) / 0.20).clamp(0.0, 1.0)
                    } else if rng.below(40) == 0 {
                        0.15
                    } else {
                        0.0
                    };
                }
            }
            let frame_a: Vec<u8> = (0..n * 4).map(|_| rng.next() as u8).collect();
            let mut frame_b = frame_a.clone();
            for chunk in frame_b.as_chunks_mut::<4>().0.iter_mut().step_by(3) {
                chunk[0] = chunk[0].wrapping_add(12);
                chunk[1] = chunk[1].wrapping_sub(8);
            }
            let mut refiner = MaskRefiner::new(width, height);
            let mut prev = base_mask.clone();
            let mut init_frame = frame_a.clone();
            refiner.refine(&mut prev, &[0.0; 0], &mut init_frame, false);

            let mut mask = base_mask.clone();
            let mut work_frame = frame_b.clone();
            let started = std::time::Instant::now();
            for step in 0..iters {
                mask.copy_from_slice(&base_mask);
                if step % 2 == 0 {
                    work_frame.copy_from_slice(&frame_b);
                } else {
                    work_frame.copy_from_slice(&frame_a);
                }
                refiner.fill_holes(&mut mask, 64);
                refiner.refine(&mut mask, &prev, &mut work_frame, true);
                std::mem::swap(&mut prev, &mut mask);
            }
            let mut checksum = 0xcbf2_9ce4_8422_2325_u64;
            for &v in &prev {
                checksum ^= u64::from(v.to_bits());
                checksum = checksum.wrapping_mul(0x1000_0000_01b3);
            }
            let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
            let us_per_frame = elapsed_ms * 1_000.0 / iters as f64;
            eprintln!(
                "MASK_REFINE_BENCH {width}x{height} iters={iters} total_ms={elapsed_ms:.3} us_per_frame={us_per_frame:.2} checksum={checksum:016x}"
            );
        }
    }
}
