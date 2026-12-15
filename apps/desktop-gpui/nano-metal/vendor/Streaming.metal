// Cap streaming additions: reuse the encoder prefix across live partial ticks.

#include <metal_stdlib>
using namespace metal;

struct EncCopyParams {
    int srcRow;
    int rows;
    int D;
    int pad;
};

kernel void enc_copy_rows_f32(device const float *src [[buffer(0)]],
                              device float *dst [[buffer(1)]],
                              constant EncCopyParams &p [[buffer(2)]],
                              uint i [[thread_position_in_grid]])
{
    const uint total = uint(p.rows * p.D);
    if (i >= total) return;
    const int row = int(i) / p.D, d = int(i) % p.D;
    dst[i] = src[size_t(p.srcRow + row) * p.D + d];
}

struct EncKVParams {
    int rows;
    int dstRow;
    int layerOffset;
    int maxT3;
    int pad;
};

kernel void enc_kv_append(device const half *qkv [[buffer(0)]],
                          device half *kCache [[buffer(1)]],
                          device half *vCache [[buffer(2)]],
                          constant EncKVParams &p [[buffer(3)]],
                          uint i [[thread_position_in_grid]])
{
    constexpr int D = 768, ST = 3 * D;
    const int vecs = p.rows * (D / 4);
    if (i >= uint(vecs)) return;
    const int row = int(i) / (D / 4), c4 = int(i) % (D / 4);
    const size_t dst = size_t(p.layerOffset) + size_t(p.dstRow + row) * D + size_t(c4) * 4;
    const size_t src = size_t(row) * ST + size_t(c4) * 4;
    *(device half4 *)(kCache + dst) = *(device const half4 *)(qkv + src + D);
    *(device half4 *)(vCache + dst) = *(device const half4 *)(qkv + src + 2 * D);
}

struct AttnTailParams {
    int tails;
    int total;
    int layerOffset;
    int pad;
};

kernel void attn_enc_tail(device const half *qkv [[buffer(0)]],
                          device const half *kCache [[buffer(1)]],
                          device const half *vCache [[buffer(2)]],
                          device half *out [[buffer(3)]],
                          constant AttnTailParams &p [[buffer(4)]],
                          uint2 tg [[threadgroup_position_in_grid]],
                          uint tid [[thread_index_in_threadgroup]],
                          uint lane [[thread_index_in_simdgroup]],
                          uint sg [[simdgroup_index_in_threadgroup]])
{
    constexpr int HD = 96, D = 768, ST = 3 * D, BK = 16, DT = HD / 8, PER = BK / 4;
    const int h = tg.y, q0 = tg.x * 32 + sg * 8;
    threadgroup half kv[32 * HD];
    threadgroup float sp[4][8 * BK];
    threadgroup half *Ks = kv, *Vs = kv + BK * HD;
    device const half *kb = kCache + size_t(p.layerOffset);
    device const half *vb = vCache + size_t(p.layerOffset);

    simdgroup_half8x8 Q[DT];
    for (int d = 0; d < DT; ++d) simdgroup_load(Q[d], qkv + size_t(q0) * ST + h * HD + d * 8, ST);
    simdgroup_float8x8 O[DT];
    for (int d = 0; d < DT; ++d) O[d] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);

    const float scaleLog2 = rsqrt(float(HD)) * M_LOG2E_F;
    const int r = lane / 4, c0 = (lane % 4) * PER;
    const int mat_row = ((lane & 16) >> 2) | ((lane >> 1) & 3);
    float m = -1e30f, l = 0;
    for (int k0 = 0; k0 < p.total; k0 += BK) {
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (int i = tid; i < BK * HD / 4; i += 128) {
            const int row = i / (HD / 4), col = (i % (HD / 4)) * 4, j = k0 + row;
            half4 kk = 0, vv = 0;
            if (j < p.total) {
                kk = *(device const half4 *)(kb + size_t(j) * D + h * HD + col);
                vv = *(device const half4 *)(vb + size_t(j) * D + h * HD + col);
            }
            *(threadgroup half4 *)(Ks + row * HD + col) = kk;
            *(threadgroup half4 *)(Vs + row * HD + col) = vv;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        for (int jt = 0; jt < BK / 8; ++jt) {
            simdgroup_float8x8 acc = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);
            for (int d = 0; d < DT; ++d) {
                simdgroup_half8x8 kt;
                simdgroup_load(kt, Ks + jt * 8 * HD + d * 8, HD, ulong2(0, 0), true);
                simdgroup_multiply_accumulate(acc, Q[d], kt, acc);
            }
            simdgroup_store(acc, sp[sg] + jt * 8, BK);
        }
        simdgroup_barrier(mem_flags::mem_threadgroup);

        float sv[PER], mx = -1e30f;
        for (int c = 0; c < PER; ++c) {
            sv[c] = k0 + c0 + c < p.total ? sp[sg][r * BK + c0 + c] * scaleLog2 : -1e30f;
            mx = max(mx, sv[c]);
        }
        mx = max(mx, simd_shuffle_xor(mx, 1));
        mx = max(mx, simd_shuffle_xor(mx, 2));
        const float mn = max(m, mx), corr = exp2(m - mn);
        simdgroup_barrier(mem_flags::mem_threadgroup);
        threadgroup half *pr = (threadgroup half *)sp[sg];
        float sum = 0;
        for (int c = 0; c < PER; ++c) {
            const float pk = exp2(sv[c] - mn);
            pr[r * BK + c0 + c] = half(pk);
            sum += pk;
        }
        sum += simd_shuffle_xor(sum, 1);
        sum += simd_shuffle_xor(sum, 2);
        l = l * corr + sum;
        m = mn;
        const float o_corr = simd_shuffle(corr, mat_row * 4);
        simdgroup_barrier(mem_flags::mem_threadgroup);

        simdgroup_half8x8 P[BK / 8];
        for (int kt = 0; kt < BK / 8; ++kt) simdgroup_load(P[kt], pr + kt * 8, BK);
        for (int d = 0; d < DT; ++d) {
            O[d].thread_elements()[0] *= o_corr;
            O[d].thread_elements()[1] *= o_corr;
            for (int kt = 0; kt < BK / 8; ++kt) {
                simdgroup_half8x8 vt;
                simdgroup_load(vt, Vs + kt * 8 * HD + d * 8, HD);
                simdgroup_multiply_accumulate(O[d], P[kt], vt, O[d]);
            }
        }
    }

    threadgroup_barrier(mem_flags::mem_threadgroup);
    const float inv_l = simd_shuffle(1.0f / l, mat_row * 4);
    threadgroup half *o = kv + sg * 8 * HD;
    for (int d = 0; d < DT; ++d) {
        simdgroup_half8x8 oh;
        oh.thread_elements()[0] = half(O[d].thread_elements()[0] * inv_l);
        oh.thread_elements()[1] = half(O[d].thread_elements()[1] * inv_l);
        simdgroup_store(oh, o + d * 8, HD);
    }
    simdgroup_barrier(mem_flags::mem_threadgroup);
    for (int i = lane; i < 8 * HD; i += 32) {
        const int row = i / HD, col = i % HD, t = q0 + row;
        if (t < p.tails) out[size_t(t) * D + h * HD + col] = o[i];
    }
}

inline float silu_tail(float x) { return x / (1.0f + exp(-x)); }

struct DWTailParams {
    int rows;
    int start;
    int pad0;
    int pad1;
};

inline float dw_tail_get(device const half *gCache, device const half *g, int c, int start, int rows, int s)
{
    if (s >= 0) return s < rows ? float(g[s * 768 + c]) : 0.0f;
    const int row = start + s;
    return row >= 0 ? float(gCache[row * 768 + c]) : 0.0f;
}

kernel void dwconv_silu_tail(device const half *gCache [[buffer(0)]],
                             device const half *g [[buffer(1)]],
                             device const float *w [[buffer(2)]],
                             device const float *b [[buffer(3)]],
                             device half *y [[buffer(4)]],
                             constant DWTailParams &p [[buffer(5)]],
                             uint2 gid [[thread_position_in_grid]])
{
    constexpr int C = 768, KS = 9, PAD = 4, TW = 4;
    const int c = gid.x, t0 = gid.y * TW;
    if (c >= C || t0 >= p.rows) return;
    const float bc = b[c];
    float wk[KS];
    _Pragma("unroll")
    for (int k = 0; k < KS; ++k) wk[k] = w[k * C + c];
    float win[8];
    _Pragma("unroll")
    for (int i = 0; i < 8; ++i) win[i] = dw_tail_get(gCache, g, c, p.start, p.rows, t0 - PAD + i);
    for (int u = 0; u < TW; ++u) {
        const int t = t0 + u;
        if (t >= p.rows) break;
        const float newest = dw_tail_get(gCache, g, c, p.start, p.rows, t + PAD);
        const float acc = bc
            + wk[0] * win[0] + wk[1] * win[1] + wk[2] * win[2] + wk[3] * win[3]
            + wk[4] * win[4] + wk[5] * win[5] + wk[6] * win[6] + wk[7] * win[7]
            + wk[8] * newest;
        y[t * C + c] = half(silu_tail(acc));
        _Pragma("unroll")
        for (int i = 0; i < 7; ++i) win[i] = win[i + 1];
        win[7] = newest;
    }
}

struct GStoreParams {
    int rows;
    int dstRow;
    int pad0;
    int pad1;
};

kernel void enc_g_store(device half *gCache [[buffer(0)]],
                        device const half *g [[buffer(1)]],
                        constant GStoreParams &p [[buffer(2)]],
                        uint i [[thread_position_in_grid]])
{
    constexpr int D = 768;
    const int total = p.rows * D;
    if (int(i) >= total) return;
    const int row = int(i) / D, c = int(i) % D;
    gCache[size_t(p.dstRow + row) * D + c] = g[row * D + c];
}

struct CrossKVAppendParams {
    int Ttail;
    int dst0;
    int maxT3;
    int L;
    int H;
    float eps;
    int pad0;
    int pad1;
};

kernel void cross_kv_append(device const half *src [[buffer(0)]],
                            device const float *kn [[buffer(1)]],
                            device half *dst [[buffer(2)]],
                            constant CrossKVAppendParams &p [[buffer(3)]],
                            uint2 tg [[threadgroup_position_in_grid]],
                            uint lane [[thread_index_in_simdgroup]],
                            uint sg [[simdgroup_index_in_threadgroup]])
{
    constexpr int HD = 128;
    const int t = tg.x, l = tg.y, h = sg;
    if (t >= p.Ttail || l >= p.L || h >= p.H) return;
    const size_t srcBase = (size_t(t) * p.L + l) * (2 * p.H * HD);
    const device half4 *kIn = (const device half4 *)(src + srcBase + h * HD);
    const device half4 *vIn = (const device half4 *)(src + srcBase + (p.H + h) * HD);
    const device float4 *w = (const device float4 *)(kn + l * HD);
    float4 kv = float4(kIn[lane]);
    const half4 vv = vIn[lane];
    const float r = rsqrt(simd_sum(dot(kv, kv)) / float(HD) + p.eps);
    kv *= r * w[lane];
    const size_t dstLayer = size_t(l) * 2 * p.H * p.maxT3 * HD;
    const size_t dstT = size_t(p.dst0 + t);
    device half4 *kOut = (device half4 *)(dst + dstLayer + size_t(h) * p.maxT3 * HD + dstT * HD);
    device half4 *vOut = (device half4 *)(dst + dstLayer + size_t(p.H + h) * p.maxT3 * HD + dstT * HD);
    kOut[lane] = half4(kv);
    vOut[lane] = vv;
}
