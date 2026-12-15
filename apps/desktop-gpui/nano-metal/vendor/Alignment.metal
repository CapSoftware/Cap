// The word timestamp heads (Alignment.swift): the small kernels around their matrix multiplies, which run on the
// engine's `gemm` (Kernels.metal). Compiled only when timestamps are first asked for.
//
//   - word timestamp (CTC) head: logits = W · h8 per encoder frame (gemm), then each frame's log-sum-exp (align_lse),
//     so the CPU reads only the classes it aligns.
//   - word boundary head, per spectrogram frame (10 ms), as transformers' CohereAsrV2AlignmentHead:
//       h = enc_proj(h18)[f / 8] + sub[f % 8] + mel_proj(normalized mel)       (align_expand, align_mel_cols + gemm)
//       4x: h += pw(gelu(conv_d(groupnorm(h))))                               (align_stats*, align_norm_cols + gemm,
//                                                                               align_gelu, gemm)
//       logits = classifier(h)                                                 (align_classify)
//     A dilated convolution runs as one multiply over "columns": each frame's 5 taps side by side.

#include <metal_stdlib>
using namespace metal;

// fp32 rows (the encoder's residual stream after a block) to fp16, the input of a multiply.
kernel void align_capture(device const float4 *x [[buffer(0)]],
                          device half4 *y [[buffer(1)]],
                          constant uint &n4 [[buffer(2)]],
                          constant uint &offset4 [[buffer(3)]],
                          uint i [[thread_position_in_grid]])
{
    if (i < n4) y[offset4 + i] = half4(x[i]);
}

// lse[row] = log(sum(exp(logits[row, :C]))), one threadgroup per row.
kernel void align_lse(device const float *logits [[buffer(0)]],
                      device float *lse [[buffer(1)]],
                      constant int &C [[buffer(2)]],
                      uint row [[threadgroup_position_in_grid]],
                      uint tid [[thread_position_in_threadgroup]],
                      uint tpg [[threads_per_threadgroup]],
                      uint lane [[thread_index_in_simdgroup]],
                      uint sg [[simdgroup_index_in_threadgroup]])
{
    threadgroup float part[32];
    device const float *r = logits + (ulong)row * C;
    float m = -INFINITY;
    for (int c = tid; c < C; c += tpg) m = max(m, r[c]);
    m = simd_max(m);
    if (lane == 0) part[sg] = m;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const uint nsg = (tpg + 31) / 32;
    m = part[0];
    for (uint g = 1; g < nsg; ++g) m = max(m, part[g]);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    float s = 0;
    for (int c = tid; c < C; c += tpg) s += precise::exp(r[c] - m);
    s = simd_sum(s);
    if (lane == 0) part[sg] = s;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (tid == 0) {
        float total = 0;
        for (uint g = 0; g < nsg; ++g) total += part[g];
        lse[row] = m + precise::log(total);
    }
}

// h[f, c] = e[f / 8, c] + sub[f % 8, c]: the encoder projection spread over the spectrogram frames (the mel
// projection is added by the multiply after this, as a residual).
kernel void align_expand(device const float *e [[buffer(0)]],
                         device const float *sub [[buffer(1)]],
                         device float *h [[buffer(2)]],
                         constant int2 &dims [[buffer(3)]],  // (frames, width)
                         uint2 gid [[thread_position_in_grid]])
{
    const int c = gid.x, f = gid.y;
    if (f >= dims.x || c >= dims.y) return;
    h[f * dims.y + c] = e[(f >> 3) * dims.y + c] + sub[(f & 7) * dims.y + c];
}

// cols[f, k * 128 + m] = normalized mel bin m at frame f + k - 2 (zero outside the clip), for the 5-tap mel projection.
// The engine keeps the raw log-mel and its per-bin (mean, 1 / (std + eps)), as sub_conv0 reads them.
kernel void align_mel_cols(device const float *mel [[buffer(0)]],
                           device const float2 *stats [[buffer(1)]],
                           device half *cols [[buffer(2)]],
                           constant int &T [[buffer(3)]],
                           uint2 gid [[thread_position_in_grid]])
{
    const int j = gid.x, f = gid.y;  // j in [0, 640)
    if (f >= T || j >= 640) return;
    const int k = j >> 7, m = j & 127, src = f + k - 2;
    const float v = (src >= 0 && src < T) ? (mel[src * 128 + m] - stats[m].x) * stats[m].y : 0.0f;
    cols[f * 640 + j] = half(v);
}

// GroupNorm with one group: the mean and variance of all of h[T, 256]. Each threadgroup takes 16 frames (4096 values,
// 16 per thread) and writes (count, mean, M2) of them; align_stats_final combines those (Chan et al.).
kernel void align_stats_partial(device const float *h [[buffer(0)]],
                                device float4 *partial [[buffer(1)]],
                                constant int &n [[buffer(2)]],  // values: frames * 256
                                uint g [[threadgroup_position_in_grid]],
                                uint tid [[thread_position_in_threadgroup]],
                                uint lane [[thread_index_in_simdgroup]],
                                uint sg [[simdgroup_index_in_threadgroup]])
{
    threadgroup float part[8];
    threadgroup float shared_mean;
    const int base = g * 4096;
    const int count = min(4096, n - base);
    float v[16];
    float s = 0;
    _Pragma("unroll")
    for (int i = 0; i < 16; ++i) {
        const int idx = base + i * 256 + int(tid);
        v[i] = (i * 256 + int(tid) < count) ? h[idx] : 0.0f;
        s += v[i];
    }
    s = simd_sum(s);
    if (lane == 0) part[sg] = s;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (tid == 0) {
        float t = 0;
        for (int i = 0; i < 8; ++i) t += part[i];
        shared_mean = t / count;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const float mean = shared_mean;
    float m2 = 0;
    _Pragma("unroll")
    for (int i = 0; i < 16; ++i) {
        if (i * 256 + int(tid) < count) { const float d = v[i] - mean; m2 += d * d; }
    }
    m2 = simd_sum(m2);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (lane == 0) part[sg] = m2;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (tid == 0) {
        float t = 0;
        for (int i = 0; i < 8; ++i) t += part[i];
        partial[g] = float4(count, mean, t, 0);
    }
}

// Combines the partials into (mean, 1 / sqrt(var + eps)), the population variance as torch's GroupNorm uses.
kernel void align_stats_final(device const float4 *partial [[buffer(0)]],
                              device float2 *stats [[buffer(1)]],
                              constant int &groups [[buffer(2)]],
                              constant float &eps [[buffer(3)]],
                              uint tid [[thread_position_in_threadgroup]])
{
    threadgroup float3 acc[256];
    float n = 0, mean = 0, m2 = 0;
    for (int g = tid; g < groups; g += 256) {
        const float4 p = partial[g];
        const float tot = n + p.x, d = p.y - mean;
        mean += d * p.x / tot;
        m2 += p.z + d * d * n * p.x / tot;
        n = tot;
    }
    acc[tid] = float3(n, mean, m2);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint stride = 128; stride > 0; stride >>= 1) {
        if (tid < stride) {
            const float3 a = acc[tid], b = acc[tid + stride];
            const float tot = a.x + b.x;
            if (tot > 0) {
                const float d = b.y - a.y;
                acc[tid] = float3(tot, a.y + d * b.x / tot, a.z + b.z + d * d * a.x * b.x / tot);
            }
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    if (tid == 0) {
        const float3 a = acc[0];
        stats[0] = float2(a.y, rsqrt(a.z / a.x + eps));
    }
}

// cols[f, k * 256 + c] = groupnorm(h)[f + (k - 2) * dilation, c] (zero outside the clip), for a 5-tap dilated
// convolution. One thread per 4 channels of one tap.
kernel void align_norm_cols(device const float4 *h [[buffer(0)]],
                            device const float2 *stats [[buffer(1)]],
                            device const float4 *w [[buffer(2)]],
                            device const float4 *b [[buffer(3)]],
                            device half4 *cols [[buffer(4)]],
                            constant int2 &td [[buffer(5)]],  // (frames, dilation)
                            uint2 gid [[thread_position_in_grid]])
{
    const int j = gid.x, f = gid.y;  // j in [0, 5 * 64)
    if (f >= td.x || j >= 320) return;
    const int k = j >> 6, c4 = j & 63, src = f + (k - 2) * td.y;
    half4 v = half4(0);
    if (src >= 0 && src < td.x) {
        const float2 s = stats[0];
        v = half4((h[src * 64 + c4] - s.x) * s.y * w[c4] + b[c4]);
    }
    cols[f * 320 + j] = v;
}

// Exact GELU (erf form, as torch's nn.GELU()), fp32 in, fp16 out. erf from Abramowitz and Stegun 7.1.26 is too coarse
// here, so it uses the complementary error function of Numerical Recipes (erfcc, fractional error under 1.2e-7).
inline float erf_precise(float x) {
    const float z = fabs(x), t = 1.0f / (1.0f + 0.5f * z);
    const float r = t * precise::exp(-z * z - 1.26551223f + t * (1.00002368f + t * (0.37409196f + t * (0.09678418f +
        t * (-0.18628806f + t * (0.27886807f + t * (-1.13520398f + t * (1.48851587f + t * (-0.82215223f +
        t * 0.17087277f)))))))));
    return x >= 0 ? 1.0f - r : r - 1.0f;
}

kernel void align_gelu(device const float4 *x [[buffer(0)]],
                       device half4 *y [[buffer(1)]],
                       constant uint &n4 [[buffer(2)]],
                       uint i [[thread_position_in_grid]])
{
    if (i >= n4) return;
    const float4 v = x[i];
    y[i] = half4(0.5f * v * (1.0f + float4(erf_precise(v.x * M_SQRT1_2_F), erf_precise(v.y * M_SQRT1_2_F),
                                           erf_precise(v.z * M_SQRT1_2_F), erf_precise(v.w * M_SQRT1_2_F))));
}

// out[f] = (start, end) logits = W[2, 256] · h[f] + b, one simdgroup per frame.
kernel void align_classify(device const float4 *h [[buffer(0)]],
                           device const float4 *w [[buffer(1)]],
                           device const float *b [[buffer(2)]],
                           device float2 *out [[buffer(3)]],
                           constant int &T [[buffer(4)]],
                           uint f [[threadgroup_position_in_grid]],
                           uint lane [[thread_index_in_simdgroup]])
{
    if (int(f) >= T) return;
    float s0 = 0, s1 = 0;
    _Pragma("unroll")
    for (int i = 0; i < 2; ++i) {
        const int c4 = lane + 32 * i;
        const float4 v = h[f * 64 + c4];
        s0 += dot(v, w[c4]);
        s1 += dot(v, w[64 + c4]);
    }
    s0 = simd_sum(s0);
    s1 = simd_sum(s1);
    if (lane == 0) out[f] = float2(s0 + b[0], s1 + b[1]);
}
