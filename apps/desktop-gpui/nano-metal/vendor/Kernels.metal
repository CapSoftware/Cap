// Cohere Transcribe 2.0 Nano: every GPU kernel the engine runs.
//
// Conventions
//   - Exported weights are fp16, row-major [out, in] (PyTorch's Linear layout). Small vectors (norm weights, biases) are
//     fp32. The decoder's matrices are re-packed at load into 4-bit groups (see gemv_q4), the encoder's stay fp16.
//   - Activations entering a matrix multiply are fp16; the residual streams stay fp32 (the encoder's reaches ~900,
//     where fp16 keeps only half a unit of precision).
//   - Matrix multiplies on whole sequences use Metal 4 tensor ops (MetalPerformancePrimitives), which run on the
//     GPU's matrix units; the work after a multiply (bias, activation, residual add) happens on the result while it is
//     still in registers ("epilogue"), so nothing makes an extra trip through memory.
//   - The decoder runs one token at a time (the prompt in one step), so it is bound by how fast the GPU can stream its
//     weights: the matrix-vector products are written to keep many loads in flight, and steps are queued far ahead
//     of the CPU, with the position and the end-of-text flag kept on the GPU.

#include <metal_stdlib>
#include <metal_tensor>
#include <MetalPerformancePrimitives/MetalPerformancePrimitives.h>

using namespace metal;
using namespace mpp::tensor_ops;

// ---------------------------------------------------------------------------------------------------------------------
// Sequence matrix multiply:  Y[M, N] = X[M, K] · W[N, K]ᵀ, then an epilogue.
//
//   EPI_STORE     y = acc + b                       -> half out[M, N]
//   EPI_SWIGLU    y = silu(acc_g + b_g) * (acc_u + b_u), g = column n, u = column n + N   -> half out[M, N]
//   EPI_GLU       y = (acc_a + b_a) * sigmoid(acc_b + b_b), same pairing                     -> half out[M, N]
//   EPI_SILU      y = silu(acc + b)                 -> half out[M, N]
//   EPI_RESIDUAL  x[m, n] += scale * (acc + b)      -> float residual[M, N]
//   EPI_FLOAT     y = acc + b                       -> float out[M, N]
//
// For the paired epilogues N is the output width and W has 2N rows (the gate/a rows first, then the up/b rows), so the
// threadgroup runs two multiplies with the same descriptor: their cooperative results share one layout, which pairs
// element i of one with element i of the other.
// ---------------------------------------------------------------------------------------------------------------------

constant int EPI [[function_constant(0)]];
constant bool HAS_BIAS [[function_constant(1)]];
constant bool HAS_SCALE [[function_constant(8)]];
constant bool HAS_SCALE_ = is_function_constant_defined(HAS_SCALE) ? HAS_SCALE : false;
constant int EPI_STORE = 0, EPI_SWIGLU = 1, EPI_GLU = 2, EPI_SILU = 3, EPI_RESIDUAL = 4, EPI_FLOAT = 5, EPI_ARGMAX = 6;

struct GemmParams {
    int M, N, K;
    float scale;
};

inline float silu(float x) { return x / (1.0f + exp(-x)); }
inline float sigmoid(float x) { return 1.0f / (1.0f + exp(-x)); }

// The tile (TM x TN, NSG simdgroups) is a template parameter; the engine picks one per shape (see Engine.gemmTile).
template <int TM, int TN, int NSG>
kernel void gemm(device const half *X [[buffer(0)]],
                 device const half *W [[buffer(1)]],
                 device const float *bias [[buffer(2)]],
                 device void *out [[buffer(3)]],
                 constant GemmParams &p [[buffer(4)]],
                 uint2 tg [[threadgroup_position_in_grid]])
{
    const bool paired = EPI == EPI_SWIGLU || EPI == EPI_GLU;
    const int m0 = tg.y * TM, n0 = tg.x * TN;

    auto tX = tensor<device half, dextents<int32_t, 2>, tensor_inline>((device half *)X, dextents<int32_t, 2>(p.K, p.M));
    auto tW = tensor<device half, dextents<int32_t, 2>, tensor_inline>((device half *)W,
                                                                       dextents<int32_t, 2>(p.K, paired ? 2 * p.N : p.N));
    constexpr auto desc = matmul2d_descriptor(TM, TN, static_cast<int>(dynamic_extent), false, true, false);
    matmul2d<desc, execution_simdgroups<NSG>> op;

    auto mX = tX.slice(0, m0);
    auto mW = tW.slice(0, n0);
    auto acc = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW), float>();
    op.run(mX, mW, acc);

    const bool inside = (m0 + TM <= p.M) && (n0 + TN <= p.N);

    if (paired) {
        auto mW2 = tW.slice(0, n0 + p.N);
        auto acc2 = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW2), float>();
        op.run(mX, mW2, acc2);
        device half *Y = (device half *)out;
        _Pragma("unroll")
        for (uint16_t i = 0; i < acc.get_capacity(); ++i) {
            if (!acc.is_valid_element(i)) continue;
            auto idx = acc.get_multidimensional_index(i);  // (n, m) within the tile
            int n = n0 + idx[0], m = m0 + idx[1];
            if (!inside && (n >= p.N || m >= p.M)) continue;
            float a = acc[i], b = acc2[i];
            if (HAS_BIAS) { a += bias[n]; b += bias[n + p.N]; }
            Y[m * p.N + n] = half(EPI == EPI_SWIGLU ? silu(a) * b : a * sigmoid(b));
        }
        return;
    }

    _Pragma("unroll")
    for (uint16_t i = 0; i < acc.get_capacity(); ++i) {
        if (!acc.is_valid_element(i)) continue;
        auto idx = acc.get_multidimensional_index(i);
        int n = n0 + idx[0], m = m0 + idx[1];
        if (!inside && (n >= p.N || m >= p.M)) continue;
        float y = acc[i];
        if (HAS_BIAS) y += bias[n];
        if (EPI == EPI_RESIDUAL) {
            device float *R = (device float *)out;
            R[m * p.N + n] += p.scale * y;
        } else if (EPI == EPI_FLOAT) {
            ((device float *)out)[m * p.N + n] = y;
        } else {
            ((device half *)out)[m * p.N + n] = half(EPI == EPI_SILU ? silu(y) : y);
        }
    }
}

template [[host_name("gemm_8x32_1")]] kernel void gemm<8, 32, 1>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_8x32_2")]] kernel void gemm<8, 32, 2>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_8x64_2")]] kernel void gemm<8, 64, 2>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_8x64_4")]] kernel void gemm<8, 64, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_8x128_4")]] kernel void gemm<8, 128, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_16x32_1")]] kernel void gemm<16, 32, 1>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_16x64_2")]] kernel void gemm<16, 64, 2>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_16x128_4")]] kernel void gemm<16, 128, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_32x32_1")]] kernel void gemm<32, 32, 1>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_32x64_2")]] kernel void gemm<32, 64, 2>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_64x32_4")]] kernel void gemm<64, 32, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_32x32_4")]] kernel void gemm<32, 32, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_32x64_4")]] kernel void gemm<32, 64, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_64x64_4")]] kernel void gemm<64, 64, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_128x64_4")]] kernel void gemm<128, 64, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_16x32_4")]] kernel void gemm<16, 32, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_32x16_4")]] kernel void gemm<32, 16, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_16x64_4")]] kernel void gemm<16, 64, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_32x32_2")]] kernel void gemm<32, 32, 2>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_64x32_2")]] kernel void gemm<64, 32, 2>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_16x32_2")]] kernel void gemm<16, 32, 2>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_32x128_4")]] kernel void gemm<32, 128, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_64x128_4")]] kernel void gemm<64, 128, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_128x32_4")]] kernel void gemm<128, 32, 4>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_64x64_8")]] kernel void gemm<64, 64, 8>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_128x64_8")]] kernel void gemm<128, 64, 8>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);
template [[host_name("gemm_128x128_8")]] kernel void gemm<128, 128, 8>(device const half *, device const half *,
    device const float *, device void *, constant GemmParams &, uint2);

// Native Metal 4 int8 sequence matrix multiply: Y[M, N] = (X_half[M, K] · W_i8[N, K]ᵀ) * rowScale[n] + bias[n].
// Uses hardware half x int8_t -> float matmul2d so encoder weights take half the memory and bandwidth with one
// epilogue multiply for per-row dequantization.
template <int TM, int TN, int NSG>
kernel void gemm_q8(device const half *X [[buffer(0)]],
                    device const int8_t *W [[buffer(1)]],
                    device const float *bias [[buffer(2)]],
                    device void *out [[buffer(3)]],
                    constant GemmParams &p [[buffer(4)]],
                    device const float *rowScale [[buffer(5)]],
                    uint2 tg [[threadgroup_position_in_grid]])
{
    const bool paired = EPI == EPI_SWIGLU || EPI == EPI_GLU;
    const int m0 = tg.y * TM, n0 = tg.x * TN;

    auto tX = tensor<device half, dextents<int32_t, 2>, tensor_inline>((device half *)X, dextents<int32_t, 2>(p.K, p.M));
    auto tW = tensor<device int8_t, dextents<int32_t, 2>, tensor_inline>((device int8_t *)W,
                                                                         dextents<int32_t, 2>(p.K, paired ? 2 * p.N : p.N));
    constexpr auto desc = matmul2d_descriptor(TM, TN, static_cast<int>(dynamic_extent), false, true, false);
    matmul2d<desc, execution_simdgroups<NSG>> op;

    auto mX = tX.slice(0, m0);
    auto mW = tW.slice(0, n0);
    auto acc = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW), float>();
    op.run(mX, mW, acc);

    const bool inside = (m0 + TM <= p.M) && (n0 + TN <= p.N);

    if (paired) {
        auto mW2 = tW.slice(0, n0 + p.N);
        auto acc2 = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW2), float>();
        op.run(mX, mW2, acc2);
        device half *Y = (device half *)out;
        _Pragma("unroll")
        for (uint16_t i = 0; i < acc.get_capacity(); ++i) {
            if (!acc.is_valid_element(i)) continue;
            auto idx = acc.get_multidimensional_index(i);
            int n = n0 + idx[0], m = m0 + idx[1];
            if (!inside && (n >= p.N || m >= p.M)) continue;
            float a = acc[i] * rowScale[n], b = acc2[i] * rowScale[n + p.N];
            if (HAS_BIAS) { a += bias[n]; b += bias[n + p.N]; }
            Y[m * p.N + n] = half(EPI == EPI_SWIGLU ? silu(a) * b : a * sigmoid(b));
        }
        return;
    }

    _Pragma("unroll")
    for (uint16_t i = 0; i < acc.get_capacity(); ++i) {
        if (!acc.is_valid_element(i)) continue;
        auto idx = acc.get_multidimensional_index(i);
        int n = n0 + idx[0], m = m0 + idx[1];
        if (!inside && (n >= p.N || m >= p.M)) continue;
        float y = acc[i] * rowScale[n];
        if (HAS_BIAS) y += bias[n];
        if (EPI == EPI_RESIDUAL) {
            device float *R = (device float *)out;
            R[m * p.N + n] += p.scale * y;
        } else if (EPI == EPI_FLOAT) {
            ((device float *)out)[m * p.N + n] = y;
        } else {
            ((device half *)out)[m * p.N + n] = half(EPI == EPI_SILU ? silu(y) : y);
        }
    }
}

template [[host_name("gemm_q8_8x32_1")]] kernel void gemm_q8<8, 32, 1>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_8x32_2")]] kernel void gemm_q8<8, 32, 2>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_8x64_2")]] kernel void gemm_q8<8, 64, 2>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_8x64_4")]] kernel void gemm_q8<8, 64, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_8x128_4")]] kernel void gemm_q8<8, 128, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_16x32_1")]] kernel void gemm_q8<16, 32, 1>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_16x64_2")]] kernel void gemm_q8<16, 64, 2>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_16x128_4")]] kernel void gemm_q8<16, 128, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_32x32_1")]] kernel void gemm_q8<32, 32, 1>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_32x64_2")]] kernel void gemm_q8<32, 64, 2>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_64x32_4")]] kernel void gemm_q8<64, 32, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_32x32_4")]] kernel void gemm_q8<32, 32, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_32x64_4")]] kernel void gemm_q8<32, 64, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_64x64_4")]] kernel void gemm_q8<64, 64, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_128x64_4")]] kernel void gemm_q8<128, 64, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_16x32_4")]] kernel void gemm_q8<16, 32, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_32x16_4")]] kernel void gemm_q8<32, 16, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_16x64_4")]] kernel void gemm_q8<16, 64, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_32x32_2")]] kernel void gemm_q8<32, 32, 2>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_64x32_2")]] kernel void gemm_q8<64, 32, 2>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_16x32_2")]] kernel void gemm_q8<16, 32, 2>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_32x128_4")]] kernel void gemm_q8<32, 128, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_64x128_4")]] kernel void gemm_q8<64, 128, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_128x32_4")]] kernel void gemm_q8<128, 32, 4>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_64x64_8")]] kernel void gemm_q8<64, 64, 8>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_128x64_8")]] kernel void gemm_q8<128, 64, 8>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);
template [[host_name("gemm_q8_128x128_8")]] kernel void gemm_q8<128, 128, 8>(device const half *, device const int8_t *,
    device const float *, device void *, constant GemmParams &, device const float *, uint2);

// (testing RLXD=true as default)

// Split-K partial GEMM: grid.z = SK, writes float[SK, M, N] (or float[2, SK, M, N] when paired)
template <int TM, int TN, int NSG, int SK>
kernel void gemm_splitk(device const half *X [[buffer(0)]],
                        device const half *W [[buffer(1)]],
                        device float *part [[buffer(2)]],
                        constant GemmParams &p [[buffer(3)]],
                        uint3 tg [[threadgroup_position_in_grid]])
{
    const bool paired = EPI == EPI_SWIGLU || EPI == EPI_GLU;
    const int m0 = tg.y * TM, n0 = tg.x * TN, sk = tg.z;
    const int kChunk = ((p.K / SK) + 15) / 16 * 16;
    const int k0 = sk * kChunk;
    const int kLen = min(kChunk, p.K - k0);
    if (kLen <= 0) return;

    // Stride of X and W rows is p.K, so use tensor with extents (kLen, M) and explicit strides (1, p.K)
    auto tX = tensor<device half, dextents<int32_t, 2>, tensor_inline>((device half *)X + k0, dextents<int32_t, 2>(kLen, p.M), array<int32_t, 2>{1, p.K});
    auto tW = tensor<device half, dextents<int32_t, 2>, tensor_inline>((device half *)W + k0, dextents<int32_t, 2>(kLen, paired ? 2 * p.N : p.N), array<int32_t, 2>{1, p.K});
    constexpr auto desc = matmul2d_descriptor(TM, TN, static_cast<int>(dynamic_extent), false, true, false, matmul2d_descriptor::mode::multiply);
    matmul2d<desc, execution_simdgroups<NSG>> op;

    auto mX = tX.slice(0, m0);
    auto mW = tW.slice(0, n0);
    auto acc = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW), float>();
    op.run(mX, mW, acc);

    device float *out = part + size_t(sk) * p.M * p.N;
    const bool inside = (m0 + TM <= p.M) && (n0 + TN <= p.N);
    _Pragma("unroll")
    for (uint16_t i = 0; i < acc.get_capacity(); ++i) {
        if (!acc.is_valid_element(i)) continue;
        auto idx = acc.get_multidimensional_index(i);
        int n = n0 + idx[0], m = m0 + idx[1];
        if (inside || (n < p.N && m < p.M)) out[m * p.N + n] = acc[i];
    }

    if (paired) {
        auto mW2 = tW.slice(0, n0 + p.N);
        auto acc2 = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW2), float>();
        op.run(mX, mW2, acc2);
        device float *out2 = part + size_t(SK + sk) * p.M * p.N;
        _Pragma("unroll")
        for (uint16_t i = 0; i < acc2.get_capacity(); ++i) {
            if (!acc2.is_valid_element(i)) continue;
            auto idx = acc2.get_multidimensional_index(i);
            int n = n0 + idx[0], m = m0 + idx[1];
            if (inside || (n < p.N && m < p.M)) out2[m * p.N + n] = acc2[i];
        }
    }
}

template <int SK>
kernel void gemm_splitk_reduce(device const float4 *part [[buffer(0)]],
                               device const float4 *bias [[buffer(1)]],
                               device void *out [[buffer(2)]],
                               constant GemmParams &p [[buffer(3)]],
                               device const float4 *rowScale [[buffer(4)]],
                               uint2 gid [[thread_position_in_grid]])
{
    const int n4 = gid.x, m = gid.y, N4 = p.N / 4;
    if (n4 >= N4 || m >= p.M) return;
    const size_t stride = size_t(p.M) * N4;
    const size_t idx = size_t(m) * N4 + n4;
    if (EPI == EPI_SWIGLU || EPI == EPI_GLU) {
        float4 a = part[idx];
        float4 b = part[size_t(SK) * stride + idx];
        _Pragma("unroll")
        for (int s = 1; s < SK; ++s) {
            a += part[s * stride + idx];
            b += part[(SK + s) * stride + idx];
        }
        if (HAS_SCALE_) {
            a *= rowScale[n4];
            b *= rowScale[n4 + N4];
        }
        if (HAS_BIAS) {
            a += bias[n4];
            b += bias[n4 + N4];
        }
        float4 y = (EPI == EPI_SWIGLU) ? (a / (1.0f + exp(-a))) * b : a * (1.0f / (1.0f + exp(-b)));
        ((device half4 *)out)[idx] = half4(y);
        return;
    }
    float4 y = part[idx];
    _Pragma("unroll")
    for (int s = 1; s < SK; ++s) y += part[s * stride + idx];
    if (HAS_SCALE_) y *= rowScale[n4];
    if (HAS_BIAS) y += bias[n4];
    if (EPI == EPI_RESIDUAL) ((device float4 *)out)[idx] += p.scale * y;
    else if (EPI == EPI_FLOAT) ((device float4 *)out)[idx] = y;
    else if (EPI == EPI_SILU) ((device half4 *)out)[idx] = half4(y / (1.0f + exp(-y)));
    else ((device half4 *)out)[idx] = half4(y);
}

// Split-K partial GEMM for int8 weights: scales are applied once in gemm_splitk_reduce when HAS_SCALE=true.
template <int TM, int TN, int NSG, int SK>
kernel void gemm_q8_splitk(device const half *X [[buffer(0)]],
                           device const int8_t *W [[buffer(1)]],
                           device float *part [[buffer(2)]],
                           constant GemmParams &p [[buffer(3)]],
                           uint3 tg [[threadgroup_position_in_grid]])
{
    const bool paired = EPI == EPI_SWIGLU || EPI == EPI_GLU;
    const int m0 = tg.y * TM, n0 = tg.x * TN, sk = tg.z;
    const int kChunk = ((p.K / SK) + 15) / 16 * 16;
    const int k0 = sk * kChunk;
    const int kLen = min(kChunk, p.K - k0);
    if (kLen <= 0) return;

    auto tX = tensor<device half, dextents<int32_t, 2>, tensor_inline>((device half *)X + k0, dextents<int32_t, 2>(kLen, p.M), array<int32_t, 2>{1, p.K});
    auto tW = tensor<device int8_t, dextents<int32_t, 2>, tensor_inline>((device int8_t *)W + k0, dextents<int32_t, 2>(kLen, paired ? 2 * p.N : p.N), array<int32_t, 2>{1, p.K});
    constexpr auto desc = matmul2d_descriptor(TM, TN, static_cast<int>(dynamic_extent), false, true, false, matmul2d_descriptor::mode::multiply);
    matmul2d<desc, execution_simdgroups<NSG>> op;

    auto mX = tX.slice(0, m0);
    auto mW = tW.slice(0, n0);
    auto acc = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW), float>();
    op.run(mX, mW, acc);

    device float *out = part + size_t(sk) * p.M * p.N;
    const bool inside = (m0 + TM <= p.M) && (n0 + TN <= p.N);
    _Pragma("unroll")
    for (uint16_t i = 0; i < acc.get_capacity(); ++i) {
        if (!acc.is_valid_element(i)) continue;
        auto idx = acc.get_multidimensional_index(i);
        int n = n0 + idx[0], m = m0 + idx[1];
        if (inside || (n < p.N && m < p.M)) out[m * p.N + n] = acc[i];
    }

    if (paired) {
        auto mW2 = tW.slice(0, n0 + p.N);
        auto acc2 = op.template get_destination_cooperative_tensor<decltype(mX), decltype(mW2), float>();
        op.run(mX, mW2, acc2);
        device float *out2 = part + size_t(SK + sk) * p.M * p.N;
        _Pragma("unroll")
        for (uint16_t i = 0; i < acc2.get_capacity(); ++i) {
            if (!acc2.is_valid_element(i)) continue;
            auto idx = acc2.get_multidimensional_index(i);
            int n = n0 + idx[0], m = m0 + idx[1];
            if (inside || (n < p.N && m < p.M)) out2[m * p.N + n] = acc2[i];
        }
    }
}

template [[host_name("gemm_splitk2_8x32_2")]] kernel void gemm_splitk<8, 32, 2, 2>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk2_8x64_2")]] kernel void gemm_splitk<8, 64, 2, 2>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk2_16x32_1")]] kernel void gemm_splitk<16, 32, 1, 2>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk2_16x32_2")]] kernel void gemm_splitk<16, 32, 2, 2>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk2_16x64_2")]] kernel void gemm_splitk<16, 64, 2, 2>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk2_16x64_4")]] kernel void gemm_splitk<16, 64, 4, 2>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk2_32x32_2")]] kernel void gemm_splitk<32, 32, 2, 2>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk2_reduce")]] kernel void gemm_splitk_reduce<2>(device const float4 *, device const float4 *, device void *, constant GemmParams &, device const float4 *, uint2);

template [[host_name("gemm_splitk4_8x32_2")]] kernel void gemm_splitk<8, 32, 2, 4>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk4_8x64_2")]] kernel void gemm_splitk<8, 64, 2, 4>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk4_16x32_1")]] kernel void gemm_splitk<16, 32, 1, 4>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk4_16x32_2")]] kernel void gemm_splitk<16, 32, 2, 4>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk4_16x64_2")]] kernel void gemm_splitk<16, 64, 2, 4>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk4_16x64_4")]] kernel void gemm_splitk<16, 64, 4, 4>(device const half *, device const half *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_splitk4_reduce")]] kernel void gemm_splitk_reduce<4>(device const float4 *, device const float4 *, device void *, constant GemmParams &, device const float4 *, uint2);

template [[host_name("gemm_q8_splitk2_8x32_2")]] kernel void gemm_q8_splitk<8, 32, 2, 2>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk2_8x64_2")]] kernel void gemm_q8_splitk<8, 64, 2, 2>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk2_16x32_1")]] kernel void gemm_q8_splitk<16, 32, 1, 2>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk2_16x32_2")]] kernel void gemm_q8_splitk<16, 32, 2, 2>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk2_16x64_2")]] kernel void gemm_q8_splitk<16, 64, 2, 2>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk2_16x64_4")]] kernel void gemm_q8_splitk<16, 64, 4, 2>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk2_32x32_2")]] kernel void gemm_q8_splitk<32, 32, 2, 2>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);

template [[host_name("gemm_q8_splitk4_8x32_2")]] kernel void gemm_q8_splitk<8, 32, 2, 4>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk4_8x64_2")]] kernel void gemm_q8_splitk<8, 64, 2, 4>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk4_16x32_1")]] kernel void gemm_q8_splitk<16, 32, 1, 4>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk4_16x32_2")]] kernel void gemm_q8_splitk<16, 32, 2, 4>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk4_16x64_2")]] kernel void gemm_q8_splitk<16, 64, 2, 4>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);
template [[host_name("gemm_q8_splitk4_16x64_4")]] kernel void gemm_q8_splitk<16, 64, 4, 4>(device const half *, device const int8_t *, device float *, constant GemmParams &, uint3);

// ---------------------------------------------------------------------------------------------------------------------
// Decoder state, shared by every per-token kernel. The decoder's steps are encoded many at a time without waiting for
// the CPU; once a step writes the end token, `done` is set and every later kernel returns at once.
//
// A step feeds in M consecutive tokens ending at position `pos` (row i is position pos - (M - 1) + i): the first step
// feeds the whole prompt at once (its matrices are read once for all its tokens), every later step one token.
// ---------------------------------------------------------------------------------------------------------------------

struct DecState {
    int pos;        // position of the last token being fed in
    int done;
    int promptLen;
    int maxLen;
    int eos;
    int pad[3];
};

constant bool GATED [[function_constant(2)]];
constant bool GATED_ = is_function_constant_defined(GATED) ? GATED : false;

inline bool skip_step(device const DecState *st) { return GATED_ && st->done; }

// Decoder rows fed per step at most (the prompt is 6 tokens).
constant int MAX_ROWS = 8;

// ---------------------------------------------------------------------------------------------------------------------
// RMSNorm of fp32 rows into fp16 rows (the input of the next matrix multiply).
// ---------------------------------------------------------------------------------------------------------------------

struct NormParams {
    int D;
    float eps;
};

kernel void rmsnorm_rows(device const float *x [[buffer(0)]],
                         device const float *w [[buffer(1)]],
                         device half *y [[buffer(2)]],
                         constant NormParams &p [[buffer(3)]],
                         uint row [[threadgroup_position_in_grid]],
                         uint tid [[thread_position_in_threadgroup]],
                         uint tpg [[threads_per_threadgroup]],
                         uint lane [[thread_index_in_simdgroup]],
                         uint sg [[simdgroup_index_in_threadgroup]])
{
    const int D4 = p.D >> 2;
    device const float4 *xr4 = (device const float4 *)(x + row * p.D);
    device const float4 *w4 = (device const float4 *)w;
    device half4 *yr4 = (device half4 *)(y + row * p.D);
    if (tpg == 64 && D4 == 192) {
        threadgroup float part[2];
        float4 xv[3];
        float ss = 0;
        _Pragma("unroll")
        for (int i = 0; i < 3; ++i) {
            xv[i] = xr4[tid + 64 * i];
            ss += dot(xv[i], xv[i]);
        }
        ss = simd_sum(ss);
        if (lane == 0) part[sg] = ss;
        threadgroup_barrier(mem_flags::mem_threadgroup);
        const float r = rsqrt((part[0] + part[1]) / p.D + p.eps);
        _Pragma("unroll")
        for (int i = 0; i < 3; ++i) {
            const int idx = tid + 64 * i;
            yr4[idx] = half4(xv[i] * (r * w4[idx]));
        }
        return;
    }
    threadgroup float part[32];
    float ss = 0;
    for (int i = tid; i < D4; i += tpg) {
        const float4 v = xr4[i];
        ss += dot(v, v);
    }
    ss = simd_sum(ss);
    if (lane == 0) part[sg] = ss;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (sg == 0) {
        float t = lane < (tpg + 31) / 32 ? part[lane] : 0.0f;
        t = simd_sum(t);
        if (lane == 0) part[0] = t;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const float r = rsqrt(part[0] / p.D + p.eps);
    for (int i = tid; i < D4; i += tpg) yr4[i] = half4(xr4[i] * (r * w4[i]));
}

// ---------------------------------------------------------------------------------------------------------------------
// Matrix-vector products for the decoder: y[v][N] = W[N, K] · x[v][K] for the M (<= NV) rows v of a step, over quantised
// weights, so each token reads far fewer bytes. Epilogues as in `gemm`: EPI_STORE, EPI_SWIGLU (W has 2N rows),
// EPI_RESIDUAL, EPI_FLOAT. Rows are strided by K (x) and N (y). The weights of a group are loaded once for all rows.
//
// With NORM, x is the fp32 residual stream and the product includes the RMSNorm in front of it: each lane scales the x
// values it reads by the norm's weight, and the 1/rms factor comes from the squares of those same values, so the norm
// costs no extra pass. (Folding the weight into W before quantising would be cheaper still, but a few large norm
// weights then set each row's scale and cost the other columns precision: 16 of 200 test transcripts changed.)
//
// Each simdgroup owns GV_ROWS output rows (template parameter, chosen per shape by the engine).
// ---------------------------------------------------------------------------------------------------------------------

constant bool NORM [[function_constant(4)]];
constant bool NORM_ = is_function_constant_defined(NORM) ? NORM : false;
constant bool TG_CACHE [[function_constant(5)]];
constant bool TG_CACHE_ = is_function_constant_defined(TG_CACHE) ? TG_CACHE : false;
constant bool SKIP_INV [[function_constant(6)]];
constant bool SKIP_INV_ = is_function_constant_defined(SKIP_INV) ? SKIP_INV : false;
constant int G_CONST [[function_constant(7)]];
constant int G_CONST_ = is_function_constant_defined(G_CONST) ? G_CONST : 0;

struct GemvParams {
    int N, K;
    int M;        // rows fed this step (<= NV)
    float scale;  // EPI_RESIDUAL multiplier
    float eps;    // NORM epsilon
};

struct ArgmaxPair {
    float val;
    int idx;
};

template <int LANES>
inline float lane_sum(float v)
{
    if (LANES == 32) return simd_sum(v);
    if (LANES >= 16) v += simd_shuffle_xor(v, 8);
    if (LANES >= 8)  v += simd_shuffle_xor(v, 4);
    v += simd_shuffle_xor(v, 2);
    v += simd_shuffle_xor(v, 1);
    return v;
}

template <int GV_ROWS, int NV, int LANES = 32>
inline void gemv_store(thread float (&acc)[GV_ROWS][NV], thread float (&acc2)[GV_ROWS][NV], thread float (&ss)[NV],
                       device void *out, constant GemvParams &p, int M, int row0, uint lane, uint slane,
                       uint sg, uint nsg, uint tg, threadgroup ArgmaxPair *tgArg, float invPre = -1.0f)
{
    if (EPI == EPI_ARGMAX) {
        const float inv = SKIP_INV_ ? 1.0f : ((invPre >= 0.0f) ? invPre : (NORM_ ? rsqrt(lane_sum<LANES>(ss[0]) / p.K + p.eps) : 1.0f));
        float best = -INFINITY;
        int bestIdx = 0x7FFFFFFF;
        for (int r = 0; r < GV_ROWS; ++r) {
            const float a = lane_sum<LANES>(acc[r][0]) * inv;
            const int n = row0 + r;
            if (slane == 0 && n < p.N) {
                if (a > best || (a == best && n < bestIdx)) { best = a; bestIdx = n; }
            }
        }
        for (int off = 16; off >= LANES; off >>= 1) {
            const float ov = simd_shuffle_down(best, off);
            const int oi = simd_shuffle_down(bestIdx, off);
            if (ov > best || (ov == best && oi < bestIdx)) { best = ov; bestIdx = oi; }
        }
        if (nsg == 1) {
            if (lane == 0) ((device ArgmaxPair *)out)[tg] = { best, bestIdx };
            return;
        }
        if (lane == 0) tgArg[sg] = { best, bestIdx };
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (sg == 0) {
            float v = lane < nsg ? tgArg[lane].val : -INFINITY;
            int idx = lane < nsg ? tgArg[lane].idx : 0x7FFFFFFF;
            for (int off = 4; off > 0; off >>= 1) {
                const float ov = simd_shuffle_down(v, off);
                const int oi = simd_shuffle_down(idx, off);
                if (ov > v || (ov == v && oi < idx)) { v = ov; idx = oi; }
            }
            if (lane == 0) ((device ArgmaxPair *)out)[tg] = { v, idx };
        }
        return;
    }
    const bool paired = EPI == EPI_SWIGLU;
    for (int v = 0; v < NV; ++v) {
        if (v >= M) break;
        const float inv = (invPre >= 0.0f) ? invPre : (NORM_ ? rsqrt(lane_sum<LANES>(ss[v]) / p.K + p.eps) : 1.0f);
        for (int r = 0; r < GV_ROWS; ++r) {
            const float a = lane_sum<LANES>(acc[r][v]) * inv;
            const float b = paired ? lane_sum<LANES>(acc2[r][v]) * inv : 0.0f;
            if (slane != 0) continue;
            const int n = row0 + r;
            if (n >= p.N) continue;
            const int o = v * p.N + n;
            if (EPI == EPI_SWIGLU) ((device half *)out)[o] = half(silu(a) * b);
            else if (EPI == EPI_RESIDUAL) ((device float *)out)[o] += p.scale * a;
            else if (EPI == EPI_FLOAT) ((device float *)out)[o] = a;
            else ((device half *)out)[o] = half(a);
        }
    }
}

// int8 weights, one fp32 scale per row (w = q * scale). Each lane reads 16 weights at a time; K must be a multiple of 512.
template <int GV_ROWS, int NV>
kernel void gemv_q8(device const char *W [[buffer(0)]],
                    device const void *xin [[buffer(1)]],
                    device const float *rowScale [[buffer(2)]],
                    device void *out [[buffer(3)]],
                    constant GemvParams &p [[buffer(4)]],
                    device const DecState *st [[buffer(5)]],
                    device const float *normW [[buffer(6)]],
                    uint tg [[threadgroup_position_in_grid]],
                    uint lane [[thread_index_in_simdgroup]],
                    uint sg [[simdgroup_index_in_threadgroup]],
                    uint nsg [[simdgroups_per_threadgroup]])
{
    if (skip_step(st)) return;
    threadgroup ArgmaxPair tgArg[8];
    const bool paired = EPI == EPI_SWIGLU;
    const int row0 = (tg * nsg + sg) * GV_ROWS;
    if (row0 >= p.N && EPI != EPI_ARGMAX) return;
    const int M = NV == 1 ? 1 : p.M;
    float acc[GV_ROWS][NV], acc2[GV_ROWS][NV], ss[NV];
    for (int v = 0; v < NV; ++v) {
        ss[v] = 0;
        for (int r = 0; r < GV_ROWS; ++r) { acc[r][v] = 0; acc2[r][v] = 0; }
    }
    if (row0 < p.N) {
        if (NV == 1) {
            for (int k = lane * 16; k < p.K; k += 512) {
                float4 x0, x1, x2, x3;
                if (NORM_) {
                    device const float4 *xf = (device const float4 *)((device const float *)xin + k);
                    x0 = xf[0]; x1 = xf[1]; x2 = xf[2]; x3 = xf[3];
                    if (!(EPI == EPI_ARGMAX && SKIP_INV_)) ss[0] += dot(x0, x0) + dot(x1, x1) + dot(x2, x2) + dot(x3, x3);
                    device const float4 *nw = (device const float4 *)(normW + k);
                    x0 *= nw[0]; x1 *= nw[1]; x2 *= nw[2]; x3 *= nw[3];
                } else {
                    device const half4 *xh = (device const half4 *)((device const half *)xin + k);
                    x0 = float4(xh[0]); x1 = float4(xh[1]); x2 = float4(xh[2]); x3 = float4(xh[3]);
                }
                _Pragma("unroll")
                for (int r = 0; r < GV_ROWS; ++r) {
                    if (row0 + r >= p.N) continue;
                    for (int half_ = 0; half_ < (paired ? 2 : 1); ++half_) {
                        const int row = row0 + r + half_ * p.N;
                        const uint4 w = *(device const uint4 *)(W + row * p.K + k);
                        const float d = (dot(float4(as_type<char4>(w.x)), x0) + dot(float4(as_type<char4>(w.y)), x1)
                                       + dot(float4(as_type<char4>(w.z)), x2) + dot(float4(as_type<char4>(w.w)), x3)) * rowScale[row];
                        if (half_ == 0) acc[r][0] += d; else acc2[r][0] += d;
                    }
                }
            }
        } else {
            float sg_s[GV_ROWS], su_s[GV_ROWS];
            _Pragma("unroll")
            for (int r = 0; r < GV_ROWS; ++r) {
                sg_s[r] = rowScale[row0 + r];
                if (paired) su_s[r] = rowScale[row0 + r + p.N];
            }
            for (int k = lane * 16; k < p.K; k += 512) {
                float4 nw0, nw1, nw2, nw3;
                if (NORM_) {
                    device const float4 *nw = (device const float4 *)(normW + k);
                    nw0 = nw[0]; nw1 = nw[1]; nw2 = nw[2]; nw3 = nw[3];
                }
                uint4 wg[GV_ROWS], wu[GV_ROWS];
                _Pragma("unroll")
                for (int r = 0; r < GV_ROWS; ++r) {
                    const int row = row0 + r;
                    wg[r] = *(device const uint4 *)(W + row * p.K + k);
                    if (paired) wu[r] = *(device const uint4 *)(W + (row + p.N) * p.K + k);
                }
                for (int v = 0; v < NV; ++v) {
                    if (v >= M) break;
                    float4 x0, x1, x2, x3;
                    if (NORM_) {
                        device const float4 *xf = (device const float4 *)((device const float *)xin + v * p.K + k);
                        x0 = xf[0]; x1 = xf[1]; x2 = xf[2]; x3 = xf[3];
                        ss[v] += dot(x0, x0) + dot(x1, x1) + dot(x2, x2) + dot(x3, x3);
                        x0 *= nw0; x1 *= nw1; x2 *= nw2; x3 *= nw3;
                    } else {
                        device const half4 *xh = (device const half4 *)((device const half *)xin + v * p.K + k);
                        x0 = float4(xh[0]); x1 = float4(xh[1]); x2 = float4(xh[2]); x3 = float4(xh[3]);
                    }
                    _Pragma("unroll")
                    for (int r = 0; r < GV_ROWS; ++r) {
                        const uint4 w = wg[r];
                        acc[r][v] += (dot(float4(as_type<char4>(w.x)), x0) + dot(float4(as_type<char4>(w.y)), x1)
                                    + dot(float4(as_type<char4>(w.z)), x2) + dot(float4(as_type<char4>(w.w)), x3)) * sg_s[r];
                        if (paired) {
                            const uint4 w2 = wu[r];
                            acc2[r][v] += (dot(float4(as_type<char4>(w2.x)), x0) + dot(float4(as_type<char4>(w2.y)), x1)
                                         + dot(float4(as_type<char4>(w2.z)), x2) + dot(float4(as_type<char4>(w2.w)), x3)) * su_s[r];
                        }
                    }
                }
            }
        }
    }
    gemv_store<GV_ROWS, NV>(acc, acc2, ss, out, p, M, row0, lane, lane, sg, nsg, tg, tgArg);
}

inline float q4_dot(uint4 w, thread const float4 *xv)
{
    const uchar4 b0 = as_type<uchar4>(w.x), b1 = as_type<uchar4>(w.y), b2 = as_type<uchar4>(w.z), b3 = as_type<uchar4>(w.w);
    return dot(float4(b0 & 15), xv[0]) + dot(float4(b1 & 15), xv[1]) + dot(float4(b2 & 15), xv[2])
         + dot(float4(b3 & 15), xv[3]) + dot(float4(b0 & 0xF0), xv[4]) + dot(float4(b1 & 0xF0), xv[5])
         + dot(float4(b2 & 0xF0), xv[6]) + dot(float4(b3 & 0xF0), xv[7]);
}

inline float q4_dot_half4(uint4 w, thread const half4 *xh)
{
    const uchar4 l0 = as_type<uchar4>(w.x & 0x0F0F0F0Fu), l1 = as_type<uchar4>(w.y & 0x0F0F0F0Fu),
                 l2 = as_type<uchar4>(w.z & 0x0F0F0F0Fu), l3 = as_type<uchar4>(w.w & 0x0F0F0F0Fu);
    const uchar4 h0 = as_type<uchar4>(w.x & 0xF0F0F0F0u), h1 = as_type<uchar4>(w.y & 0xF0F0F0F0u),
                 h2 = as_type<uchar4>(w.z & 0xF0F0F0F0u), h3 = as_type<uchar4>(w.w & 0xF0F0F0F0u);
    half4 s0 = half4(l0) * xh[0];
    half4 s1 = half4(h0) * xh[4];
    s0 = fma(half4(l1), xh[1], s0);
    s1 = fma(half4(h1), xh[5], s1);
    s0 = fma(half4(l2), xh[2], s0);
    s1 = fma(half4(h2), xh[6], s1);
    s0 = fma(half4(l3), xh[3], s0);
    s1 = fma(half4(h3), xh[7], s1);
    float4 f = float4(s0) + float4(s1);
    return (f.x + f.y) + (f.z + f.w);
}

template <int GV_ROWS>
inline void q4_accum_group(device const uint4 *W, device const half2 *sm,
                           device const void *xin, device const float *normW,
                           threadgroup const half4 *xs4, threadgroup const float *xsum_tg,
                           int G, int N, int row0, int g, bool paired, bool needNormSS,
                           thread float (&acc)[GV_ROWS], thread float (&acc2)[GV_ROWS], thread float &ss0)
{
    half4 xh[8];
    float xsum;
    if (TG_CACHE_) {
        _Pragma("unroll")
        for (int i = 0; i < 8; ++i) xh[i] = xs4[i * (G + 1) + g];
        xsum = xsum_tg[g];
    } else if (NORM_) {
        device const float4 *xf = (device const float4 *)((device const float *)xin + g * 32);
        device const float4 *nw = (device const float4 *)(normW + g * 32);
        float4 xs = 0;
        _Pragma("unroll")
        for (int i = 0; i < 8; ++i) {
            float4 v = xf[i];
            if (needNormSS) ss0 += dot(v, v);
            v *= nw[i];
            xs += v;
            xh[i] = half4(i >= 4 ? v * 0.0625f : v);
        }
        xsum = xs.x + xs.y + xs.z + xs.w;
    } else {
        device const half4 *xp = (device const half4 *)((device const half *)xin + g * 32);
        float4 xs = 0;
        _Pragma("unroll")
        for (int i = 0; i < 8; ++i) {
            xh[i] = xp[i];
            xs += float4(xh[i]);
            if (i >= 4) xh[i] *= half(0.0625f);
        }
        xsum = xs.x + xs.y + xs.z + xs.w;
    }
    uint4 wg[GV_ROWS], wu[GV_ROWS];
    half2 mg[GV_ROWS], mu[GV_ROWS];
    _Pragma("unroll")
    for (int r = 0; r < GV_ROWS; ++r) {
        if (row0 + r < N) {
            const int row = row0 + r;
            wg[r] = W[row * G + g];
            mg[r] = sm[row * G + g];
            if (paired) {
                wu[r] = W[(row + N) * G + g];
                mu[r] = sm[(row + N) * G + g];
            }
        }
    }
    _Pragma("unroll")
    for (int r = 0; r < GV_ROWS; ++r) {
        if (row0 + r < N) {
            const float2 m = float2(mg[r]);
            acc[r] += m.x * q4_dot_half4(wg[r], xh) + m.y * xsum;
            if (paired) {
                const float2 m2 = float2(mu[r]);
                acc2[r] += m2.x * q4_dot_half4(wu[r], xh) + m2.y * xsum;
            }
        }
    }
}

// 4-bit weights: each row is split into groups of 32 along K, and each group has its own scale and offset
// (w = q * scale + offset, q in 0..15). A group is one 16-byte load: byte j holds element j in its low nibble and
// element j + 16 in its high nibble. Each lane takes whole groups, so its 32 x values serve all its rows; the offset
// term needs only their sum. (Groups of 64 read 10% fewer bytes, ~4% faster per token, but moved further from fp16:
// 158 of 200 test transcripts identical against 163 for 32.)
template <int GV_ROWS, int NV, int LANES = 32>
kernel void gemv_q4(device const uint4 *W [[buffer(0)]],
                    device const void *xin [[buffer(1)]],
                    device const half2 *sm [[buffer(2)]],
                    device void *out [[buffer(3)]],
                    constant GemvParams &p [[buffer(4)]],
                    device const DecState *st [[buffer(5)]],
                    device const float *normW [[buffer(6)]],
                    threadgroup float *tgBuf [[threadgroup(0)]],
                    uint tg [[threadgroup_position_in_grid]],
                    uint lane [[thread_index_in_simdgroup]],
                    uint sg [[simdgroup_index_in_threadgroup]],
                    uint nsg [[simdgroups_per_threadgroup]])
{
    if (skip_step(st)) return;
    threadgroup ArgmaxPair tgArg[8];
    constexpr int SUBS = 32 / LANES;
    const bool paired = EPI == EPI_SWIGLU;
    const uint sub = lane / LANES, slane = lane % LANES;
    const int row0 = ((tg * nsg + sg) * SUBS + sub) * GV_ROWS;
    if (row0 >= p.N && EPI != EPI_ARGMAX) return;
    const bool activeRow = row0 < p.N;
    const int G = (G_CONST_ > 0) ? G_CONST_ : (p.K / 32), K = G * 32, M = NV == 1 ? 1 : p.M;
    float acc[GV_ROWS][NV], acc2[GV_ROWS][NV], ss[NV];
    for (int v = 0; v < NV; ++v) {
        ss[v] = 0;
        for (int r = 0; r < GV_ROWS; ++r) { acc[r][v] = 0; acc2[r][v] = 0; }
    }
    const bool needNormSS = NORM_ && !(EPI == EPI_ARGMAX && SKIP_INV_);

    if (NV == 1) {
        float invPre = -1.0f;
        threadgroup half4 *xs4 = (threadgroup half4 *)tgBuf;
        threadgroup float *xsum_tg = tgBuf + 16 * (G + 1);
        threadgroup float *tg_part = xsum_tg + G;
        if (TG_CACHE_) {
            const uint tid = sg * 32 + lane, tpg = nsg * 32;
            float ss_loc = 0;
            for (int i = tid * 4; i < K; i += tpg * 4) {
                float4 v;
                if (NORM_) {
                    v = *(device const float4 *)((device const float *)xin + i);
                    if (needNormSS) ss_loc += dot(v, v);
                    v *= *(device const float4 *)(normW + i);
                } else {
                    v = float4(*(device const half4 *)((device const half *)xin + i));
                }
                float xsum4 = v.x + v.y + v.z + v.w;
                xsum4 += simd_shuffle_xor(xsum4, 4);
                xsum4 += simd_shuffle_xor(xsum4, 2);
                xsum4 += simd_shuffle_xor(xsum4, 1);
                if ((lane & 7) == 0) xsum_tg[i >> 5] = xsum4;
                if (lane & 4) v *= 0.0625f;
                xs4[(lane & 7) * (G + 1) + (i >> 5)] = half4(v);
            }
            if (needNormSS) {
                ss_loc = simd_sum(ss_loc);
                if (lane == 0) tg_part[sg] = ss_loc;
            }
            threadgroup_barrier(mem_flags::mem_threadgroup);
            if (needNormSS) {
                float s = (lane < nsg) ? tg_part[lane] : 0.0f;
                s = simd_sum(s);
                invPre = rsqrt(s / K + p.eps);
            } else {
                invPre = 1.0f;
            }
        }
        if (activeRow) {
            float a[GV_ROWS], a2[GV_ROWS];
            _Pragma("unroll")
            for (int r = 0; r < GV_ROWS; ++r) { a[r] = 0; a2[r] = 0; }
            float ss0 = 0;
            const int nIter = (G_CONST_ > 0 && (G_CONST_ % LANES) == 0) ? (G_CONST_ / LANES) : 0;
            if (nIter > 0) {
                _Pragma("unroll")
                for (int it = 0; it < nIter; ++it) {
                    q4_accum_group<GV_ROWS>(W, sm, xin, normW, xs4, xsum_tg, G, p.N, row0, it * LANES + int(slane),
                                            paired, needNormSS, a, a2, ss0);
                }
            } else {
                for (int g = slane; g < G; g += LANES) {
                    q4_accum_group<GV_ROWS>(W, sm, xin, normW, xs4, xsum_tg, G, p.N, row0, g,
                                            paired, needNormSS, a, a2, ss0);
                }
            }
            _Pragma("unroll")
            for (int r = 0; r < GV_ROWS; ++r) { acc[r][0] = a[r]; acc2[r][0] = a2[r]; }
            ss[0] = ss0;
        }
        gemv_store<GV_ROWS, NV, LANES>(acc, acc2, ss, out, p, M, row0, lane, slane, sg, nsg, tg, tgArg, invPre);
    } else {
        for (int g = slane; g < G; g += LANES) {
            float4 nw[8];
            if (NORM_) {
                device const float4 *nwp = (device const float4 *)(normW + g * 32);
                _Pragma("unroll")
                for (int i = 0; i < 8; ++i) nw[i] = nwp[i];
            }
            uint4 wg[GV_ROWS], wu[GV_ROWS];
            float2 mg[GV_ROWS], mu[GV_ROWS];
            _Pragma("unroll")
            for (int r = 0; r < GV_ROWS; ++r) {
                const int row = row0 + r;
                wg[r] = W[row * G + g];
                mg[r] = float2(sm[row * G + g]);
                if (paired) {
                    wu[r] = W[(row + p.N) * G + g];
                    mu[r] = float2(sm[(row + p.N) * G + g]);
                }
            }
            for (int v = 0; v < NV; ++v) {
                if (v >= M) break;
                float4 xv[8];
                if (NORM_) {
                    device const float4 *xf = (device const float4 *)((device const float *)xin + v * p.K + g * 32);
                    _Pragma("unroll")
                    for (int i = 0; i < 8; ++i) { xv[i] = xf[i]; ss[v] += dot(xv[i], xv[i]); xv[i] *= nw[i]; }
                } else {
                    device const half4 *xh = (device const half4 *)((device const half *)xin + v * p.K + g * 32);
                    _Pragma("unroll")
                    for (int i = 0; i < 8; ++i) xv[i] = float4(xh[i]);
                }
                float4 xs4 = 0;
                _Pragma("unroll")
                for (int i = 0; i < 8; ++i) xs4 += xv[i];
                const float xsum = xs4.x + xs4.y + xs4.z + xs4.w;
                _Pragma("unroll")
                for (int i = 4; i < 8; ++i) xv[i] *= 0.0625f;
                _Pragma("unroll")
                for (int r = 0; r < GV_ROWS; ++r) {
                    acc[r][v] += mg[r].x * q4_dot(wg[r], xv) + mg[r].y * xsum;
                    if (paired) acc2[r][v] += mu[r].x * q4_dot(wu[r], xv) + mu[r].y * xsum;
                }
            }
        }
        gemv_store<GV_ROWS, NV, LANES>(acc, acc2, ss, out, p, M, row0, lane, slane, sg, nsg, tg, tgArg);
    }
}

template [[host_name("gemv_q8_r1")]] kernel void gemv_q8<1, 1>(device const char *, device const void *,
    device const float *, device void *, constant GemvParams &, device const DecState *, device const float *, uint, uint, uint, uint);
template [[host_name("gemv_q8_r2")]] kernel void gemv_q8<2, 1>(device const char *, device const void *,
    device const float *, device void *, constant GemvParams &, device const DecState *, device const float *, uint, uint, uint, uint);
template [[host_name("gemv_q8_r4")]] kernel void gemv_q8<4, 1>(device const char *, device const void *,
    device const float *, device void *, constant GemvParams &, device const DecState *, device const float *, uint, uint, uint, uint);
template [[host_name("gemv_q8_r8")]] kernel void gemv_q8<8, 1>(device const char *, device const void *,
    device const float *, device void *, constant GemvParams &, device const DecState *, device const float *, uint, uint, uint, uint);
template [[host_name("gemv_q8_r1_rows")]] kernel void gemv_q8<1, 8>(device const char *, device const void *,
    device const float *, device void *, constant GemvParams &, device const DecState *, device const float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_r1")]] kernel void gemv_q4<1, 1, 32>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_r2")]] kernel void gemv_q4<2, 1, 32>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_r4")]] kernel void gemv_q4<4, 1, 32>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_r8")]] kernel void gemv_q4<8, 1, 32>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l16_r1")]] kernel void gemv_q4<1, 1, 16>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l16_r2")]] kernel void gemv_q4<2, 1, 16>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l16_r4")]] kernel void gemv_q4<4, 1, 16>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l8_r1")]] kernel void gemv_q4<1, 1, 8>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l8_r2")]] kernel void gemv_q4<2, 1, 8>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l8_r4")]] kernel void gemv_q4<4, 1, 8>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_r1_rows")]] kernel void gemv_q4<1, 8, 32>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_r2_rows")]] kernel void gemv_q4<2, 8, 32>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l16_r1_rows")]] kernel void gemv_q4<1, 8, 16>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);
template [[host_name("gemv_q4_l8_r1_rows")]] kernel void gemv_q4<1, 8, 8>(device const uint4 *, device const void *,
    device const half2 *, device void *, constant GemvParams &, device const DecState *, device const float *, threadgroup float *, uint, uint, uint, uint);

// 4-bit quantisation of fp16 rows in groups of 32 (layout as gemv_q4 reads it), with each group's scale and offset from
// its range. Run once at load; one thread per group.
kernel void quantize_rows_q4(device const half *W [[buffer(0)]],
                             device uchar *Q [[buffer(1)]],
                             device half2 *SM [[buffer(2)]],
                             constant int &K [[buffer(3)]],
                             uint2 gid [[thread_position_in_grid]])  // (group, row)
{
    const int G = K / 32, g = gid.x, row = gid.y;
    if (g >= G) return;
    device const half4 *w4 = (device const half4 *)(W + size_t(row) * K + g * 32);
    float4 v[8];
    float4 vlo = 65504.0f, vhi = -65504.0f;
    _Pragma("unroll")
    for (int i = 0; i < 8; ++i) {
        v[i] = float4(w4[i]);
        vlo = min(vlo, v[i]);
        vhi = max(vhi, v[i]);
    }
    const float lo = min(min(vlo.x, vlo.y), min(vlo.z, vlo.w));
    const float hi = max(max(vhi.x, vhi.y), max(vhi.z, vhi.w));
    const half2 m = half2(half((hi - lo) / 15.0f), half(lo));
    const float scale = float(m.x), offset = float(m.y), inv = scale > 0 ? 1.0f / scale : 0.0f;
    uint w[4];
    _Pragma("unroll")
    for (int i = 0; i < 4; ++i) {
        const uint4 a = uint4(clamp(rint((v[i] - offset) * inv), 0.0f, 15.0f));
        const uint4 b = uint4(clamp(rint((v[i + 4] - offset) * inv), 0.0f, 15.0f));
        const uint4 p4 = a | (b << 4);
        w[i] = p4.x | (p4.y << 8) | (p4.z << 16) | (p4.w << 24);
    }
    *(device uint4 *)(Q + (size_t(row) * G + g) * 16) = uint4(w[0], w[1], w[2], w[3]);
    SM[size_t(row) * G + g] = m;
}

// Symmetric int8 quantisation of fp16 rows, one scale per row (run once at load). One threadgroup of 256 per row.
kernel void quantize_rows(device const half *W [[buffer(0)]],
                          device char *Q [[buffer(1)]],
                          device float *S [[buffer(2)]],
                          constant int &K [[buffer(3)]],
                          uint row [[threadgroup_position_in_grid]],
                          uint tid [[thread_position_in_threadgroup]],
                          uint lane [[thread_index_in_simdgroup]],
                          uint sg [[simdgroup_index_in_threadgroup]])
{
    threadgroup float part[8];
    device const half *w = W + size_t(row) * K;
    float mx = 0;
    for (int i = tid; i < K; i += 256) mx = max(mx, abs(float(w[i])));
    mx = simd_max(mx);
    if (lane == 0) part[sg] = mx;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    float M = 0;
    for (int g = 0; g < 8; ++g) M = max(M, part[g]);
    const float inv = M > 0 ? 127.0f / M : 0.0f;
    for (int i = tid; i < K; i += 256) Q[size_t(row) * K + i] = char(clamp(rint(float(w[i]) * inv), -127.0f, 127.0f));
    if (tid == 0) S[row] = M / 127.0f;
}

// ---------------------------------------------------------------------------------------------------------------------
// Per-head RMSNorm of Q and K, then rotary position embedding (rotate-half form), in place.
// One simdgroup per (row, head); heads [0, qHeads) are Q at qOff, the next kHeads are K at kOff.
// ---------------------------------------------------------------------------------------------------------------------

struct NormRopeParams {
    int rowStride;
    int qHeads, kHeads;
    int qOff, kOff;
    int pos0;
    int rope;
    float eps;
};

template <int HD>
kernel void qk_norm_rope(device half *buf [[buffer(0)]],
                         device const float *qw [[buffer(1)]],
                         device const float *kw [[buffer(2)]],
                         device const float *cosT [[buffer(3)]],
                         device const float *sinT [[buffer(4)]],
                         constant NormRopeParams &p [[buffer(5)]],
                         uint2 tg [[threadgroup_position_in_grid]],
                         uint lane [[thread_index_in_simdgroup]])
{
    constexpr int PER = HD / 32, HALF = HD / 2;
    threadgroup float t[HD];
    const int row = tg.x, h = tg.y;
    const bool isQ = h < p.qHeads;
    device half *v = buf + row * p.rowStride + (isQ ? p.qOff + h * HD : p.kOff + (h - p.qHeads) * HD);
    device const float *w = isQ ? qw : kw;
    float x[PER];
    float ss = 0;
    for (int i = 0; i < PER; ++i) { x[i] = float(v[lane + 32 * i]); ss += x[i] * x[i]; }
    const float r = rsqrt(simd_sum(ss) / HD + p.eps);
    for (int i = 0; i < PER; ++i) { const int d = lane + 32 * i; x[i] *= r * w[d]; t[d] = x[i]; }
    if (p.rope) {
        simdgroup_barrier(mem_flags::mem_threadgroup);
        const int pos = p.pos0 + row;
        for (int i = 0; i < PER; ++i) {
            const int d = lane + 32 * i, f = d % HALF;
            const float c = cosT[pos * HALF + f], s = sinT[pos * HALF + f];
            const float partner = d < HALF ? -t[d + HALF] : t[d - HALF];
            x[i] = x[i] * c + partner * s;
        }
    }
    for (int i = 0; i < PER; ++i) v[lane + 32 * i] = half(x[i]);
}

kernel void qk_norm_rope96(device half *buf [[buffer(0)]],
                           device const float *qw [[buffer(1)]],
                           device const float *kw [[buffer(2)]],
                           device const float2 *cosSin [[buffer(3)]],
                           constant NormRopeParams &p [[buffer(4)]],
                           uint2 tg [[threadgroup_position_in_grid]],
                           uint lane [[thread_index_in_simdgroup]],
                           uint sg [[simdgroup_index_in_threadgroup]],
                           uint nsg [[simdgroups_per_threadgroup]])
{
    constexpr int HD = 96, PER = 3, HALF = 48;
    const int row = tg.x, h = tg.y * nsg + sg;
    if (h >= p.qHeads + p.kHeads) return;
    const bool isQ = h < p.qHeads;
    device half *v = buf + row * p.rowStride + (isQ ? p.qOff + h * HD : p.kOff + (h - p.qHeads) * HD);
    device const float *w = isQ ? qw : kw;
    float x[PER];
    float ss = 0;
    _Pragma("unroll")
    for (int i = 0; i < PER; ++i) {
        x[i] = float(v[lane + 32 * i]);
        ss += x[i] * x[i];
    }
    const float r = rsqrt(simd_sum(ss) / HD + p.eps);
    _Pragma("unroll")
    for (int i = 0; i < PER; ++i) x[i] *= r * w[lane + 32 * i];
    if (p.rope) {
        const float p0 = simd_shuffle_xor(x[0], 16);
        const float p1 = simd_shuffle_xor(x[1], 16);
        const float p2 = simd_shuffle_xor(x[2], 16);
        const device float2 *cs = cosSin + (p.pos0 + row) * HALF;
        const float2 cs0 = cs[lane];
        const float2 cs1 = cs[lane < 16 ? lane + 32 : lane - 16];
        const float2 cs2 = cs[lane + 16];
        if (lane < 16) {
            x[0] = x[0] * cs0.x - p1 * cs0.y;
            x[1] = x[1] * cs1.x - p2 * cs1.y;
            x[2] = x[2] * cs2.x + p0 * cs2.y;
        } else {
            x[0] = x[0] * cs0.x - p2 * cs0.y;
            x[1] = x[1] * cs1.x + p0 * cs1.y;
            x[2] = x[2] * cs2.x + p1 * cs2.y;
        }
    }
    _Pragma("unroll")
    for (int i = 0; i < PER; ++i) v[lane + 32 * i] = half(x[i]);
}

template [[host_name("qk_norm_rope128")]] kernel void qk_norm_rope<128>(device half *, device const float *, device const float *,
    device const float *, device const float *, constant NormRopeParams &, uint2, uint);

// Encoder self-attention (bidirectional), flash-style. qkv: half [T(+32 padding rows), 3D] = q | k | v. out: half [T, D].
// Grid (ceil(T / 32), heads), 4 simdgroups: each simdgroup owns 8 queries. BK=16 keeps TG memory at 8 KiB (kv 6 KiB +
// overlapped scores/probs 2 KiB), O is rescaled directly via thread_elements(), and exp2 uses base-2 pre-scaled logits.
kernel void attn_enc(device const half *qkv [[buffer(0)]],
                     device half *out [[buffer(1)]],
                     constant int &T [[buffer(2)]],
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
    simdgroup_half8x8 Q[DT];
    for (int d = 0; d < DT; ++d) simdgroup_load(Q[d], qkv + size_t(q0) * ST + h * HD + d * 8, ST);
    simdgroup_float8x8 O[DT];
    for (int d = 0; d < DT; ++d) O[d] = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);

    const float scaleLog2 = rsqrt(float(HD)) * M_LOG2E_F;
    const int r = lane / 4, c0 = (lane % 4) * PER;
    const int mat_row = ((lane & 16) >> 2) | ((lane >> 1) & 3);
    float m = -1e30f, l = 0;
    for (int k0 = 0; k0 < T; k0 += BK) {
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (int i = tid; i < BK * HD / 4; i += 128) {
            const int row = i / (HD / 4), col = (i % (HD / 4)) * 4, j = k0 + row;
            half4 kk = 0, vv = 0;
            if (j < T) {
                kk = *(device const half4 *)(qkv + size_t(j) * ST + D + h * HD + col);
                vv = *(device const half4 *)(qkv + size_t(j) * ST + 2 * D + h * HD + col);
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
            sv[c] = k0 + c0 + c < T ? sp[sg][r * BK + c0 + c] * scaleLog2 : -1e30f;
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
        if (t < T) out[size_t(t) * D + h * HD + col] = o[i];
    }
}

// Depthwise convolution over time (kernel 9, BatchNorm folded in, weights [9][C]), then SiLU. g, y: half [T, C].
kernel void dwconv_silu(device const half *g [[buffer(0)]],
                        device const float *w [[buffer(1)]],
                        device const float *b [[buffer(2)]],
                        device half *y [[buffer(3)]],
                        constant int &T [[buffer(4)]],
                        uint2 gid [[thread_position_in_grid]])
{
    constexpr int C = 768, KS = 9, PAD = 4, TW = 4;
    const int c = gid.x, t0 = gid.y * TW;
    if (c >= C || t0 >= T) return;
    const float bc = b[c];
    float wk[KS];
    _Pragma("unroll")
    for (int k = 0; k < KS; ++k) wk[k] = w[k * C + c];
    float win[8];
    _Pragma("unroll")
    for (int i = 0; i < 8; ++i) {
        const int s = t0 - PAD + i;
        win[i] = (s >= 0 && s < T) ? float(g[s * C + c]) : 0.0f;
    }
    for (int u = 0; u < TW; ++u) {
        const int t = t0 + u;
        if (t >= T) break;
        const int s_in = t + PAD;
        const float newest = (s_in < T) ? float(g[s_in * C + c]) : 0.0f;
        const float acc = bc
            + wk[0] * win[0] + wk[1] * win[1] + wk[2] * win[2] + wk[3] * win[3]
            + wk[4] * win[4] + wk[5] * win[5] + wk[6] * win[6] + wk[7] * win[7]
            + wk[8] * newest;
        y[t * C + c] = half(silu(acc));
        _Pragma("unroll")
        for (int i = 0; i < 7; ++i) win[i] = win[i + 1];
        win[7] = newest;
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Subsampler: 3x3 stride-2 convolutions over (time, mel), channel-last [time][freq][256].
// ---------------------------------------------------------------------------------------------------------------------

// Log-mel features on the GPU, exactly as Cohere's feature extractor makes them (dither off): pre-emphasis, a centred
// STFT with a 400-sample Hann window inside a 512-point frame (zero padded), power spectrum, Slaney mel filters, log.
// Uses a 512-point real FFT (256-pt complex DIF FFT in registers + simd_shuffle_xor per simdgroup) and sparse mel
// filter ranges [k_start, k_end). mel: float [T][128].
constant int MF = 4;

inline float2 cmul(float2 a, float2 b) { return float2(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x); }

kernel void mel_frames(device const float *audio [[buffer(0)]],
                       device const float *win [[buffer(1)]],      // [400] Hann window
                       device const float2 *tw [[buffer(2)]],      // [256] W_512^k
                       device const float *F [[buffer(3)]],        // [128][257] mel filters
                       device const int2 *binRange [[buffer(4)]],  // [128] (k_start, k_end)
                       device float *mel [[buffer(5)]],
                       constant int2 &nt [[buffer(6)]],            // (samples, frames)
                       constant float2 &pg [[buffer(7)]],          // (pre-emphasis, log guard)
                       uint tg [[threadgroup_position_in_grid]],
                       uint tid [[thread_index_in_threadgroup]],
                       uint lane [[thread_index_in_simdgroup]],
                       uint sg [[simdgroup_index_in_threadgroup]])
{
    constexpr int HOP = 160, NB = 257, SPAN = HOP * (MF - 1) + 400;
    threadgroup float xs[SPAN];
    threadgroup float2 Z[MF][256];

    const int f0 = tg * MF, n = nt.x, T = nt.y;
    const int s0 = f0 * HOP - 200;
    for (int i = tid; i < SPAN; i += MF * 32) {
        const int t = s0 + i;
        float v = 0;
        if (t == 0) v = audio[0];
        else if (t > 0 && t < n) v = audio[t] - pg.x * audio[t - 1];
        xs[i] = v;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    float2 a[8];
    const int xoff = int(sg) * HOP - 56;
    _Pragma("unroll")
    for (int r = 0; r < 8; ++r) {
        const int m = r * 32 + int(lane), i0 = 2 * m, i1 = i0 + 1;
        a[r] = float2((i0 >= 56 && i0 < 456) ? xs[xoff + i0] * win[i0 - 56] : 0.0f,
                      (i1 >= 56 && i1 < 456) ? xs[xoff + i1] * win[i1 - 56] : 0.0f);
    }

    // 256-point complex DIF FFT in registers + simd_shuffle_xor
    _Pragma("unroll")
    for (int r = 0; r < 4; ++r) {
        const int j = r * 32 + int(lane);
        const float2 u = a[r], v = a[r + 4];
        a[r] = u + v;
        a[r + 4] = cmul(u - v, tw[2 * j]);
    }
    _Pragma("unroll")
    for (int b = 0; b < 8; b += 4) {
        _Pragma("unroll")
        for (int r = 0; r < 2; ++r) {
            const int j = r * 32 + int(lane);
            const float2 u = a[b + r], v = a[b + r + 2];
            a[b + r] = u + v;
            a[b + r + 2] = cmul(u - v, tw[4 * j]);
        }
    }
    _Pragma("unroll")
    for (int b = 0; b < 8; b += 2) {
        const float2 u = a[b], v = a[b + 1];
        a[b] = u + v;
        a[b + 1] = cmul(u - v, tw[8 * int(lane)]);
    }
    _Pragma("unroll")
    for (int r = 0; r < 8; ++r) {
        float2 x = a[r];
        { const float2 o = simd_shuffle_xor(x, 16); x = (lane & 16) == 0 ? (x + o) : cmul(o - x, tw[16 * int(lane & 15)]); }
        { const float2 o = simd_shuffle_xor(x, 8);  x = (lane & 8) == 0  ? (x + o) : cmul(o - x, tw[32 * int(lane & 7)]); }
        { const float2 o = simd_shuffle_xor(x, 4);  x = (lane & 4) == 0  ? (x + o) : cmul(o - x, tw[64 * int(lane & 3)]); }
        { const float2 o = simd_shuffle_xor(x, 2);  x = (lane & 2) == 0  ? (x + o) : cmul(o - x, tw[128 * int(lane & 1)]); }
        { const float2 o = simd_shuffle_xor(x, 1);  x = (lane & 1) == 0  ? (x + o) : (o - x); }
        Z[sg][reverse_bits(uint(r * 32 + int(lane))) >> 24] = x;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);

    // Unpack 512-pt real FFT power spectrum [0..256]
    float plo[4], phi[4];
    float p128 = 0;
    _Pragma("unroll")
    for (int r = 0; r < 4; ++r) {
        const int k = r * 32 + int(lane);
        if (k == 0) {
            const float2 z0 = Z[sg][0];
            const float p0 = z0.x + z0.y, p256 = z0.x - z0.y;
            plo[r] = p0 * p0;
            phi[r] = p256 * p256;
            p128 = dot(Z[sg][128], Z[sg][128]);
        } else {
            const float2 za = Z[sg][k], zb = Z[sg][256 - k];
            const float2 E = 0.5f * float2(za.x + zb.x, za.y - zb.y);
            const float2 O = 0.5f * float2(za.y + zb.y, zb.x - za.x);
            const float2 WO = cmul(tw[k], O);
            const float2 Xk = E + WO, Xmk = E - WO;
            plo[r] = dot(Xk, Xk);
            phi[r] = dot(Xmk, Xmk);
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    threadgroup float *pw = (threadgroup float *)Z[sg];
    _Pragma("unroll")
    for (int r = 0; r < 4; ++r) {
        const int k = r * 32 + int(lane);
        pw[k] = plo[r];
        pw[256 - k] = phi[r];
    }
    if (lane == 0) pw[128] = p128;
    threadgroup_barrier(mem_flags::mem_threadgroup);

    const int f = f0 + int(sg);
    if (f >= T) return;

    // Sparse mel filterbank + log
    _Pragma("unroll")
    for (int r = 0; r < 4; ++r) {
        const int b = int(lane) + 32 * r;
        const int2 rng = binRange[b];
        float m = 0;
        for (int k = rng.x; k < rng.y; ++k) m += pw[k] * F[b * NB + k];
        mel[f * 128 + b] = log(m + pg.y);
    }
}

// Per-bin mean and 1 / (unbiased std + eps) over the clip's frames. 4 threadgroups of 256 (8 simdgroups x 32 bins).
kernel void mel_stats(device const float *mel [[buffer(0)]],
                      device float2 *stats [[buffer(1)]],
                      constant int &T [[buffer(2)]],
                      constant float &eps [[buffer(3)]],
                      uint tg [[threadgroup_position_in_grid]],
                      uint lane [[thread_index_in_simdgroup]],
                      uint sg [[simdgroup_index_in_threadgroup]])
{
    threadgroup float part[8][32];
    const int b = tg * 32 + lane;
    float s = 0;
    for (int t = sg; t < T; t += 8) s += mel[t * 128 + b];
    part[sg][lane] = s;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (sg == 0) {
        float total = 0;
        _Pragma("unroll")
        for (int g = 0; g < 8; ++g) total += part[g][lane];
        part[0][lane] = total / T;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const float mean = part[0][lane];
    // Every simdgroup must read the mean before part[] is reused for the variance below.
    threadgroup_barrier(mem_flags::mem_threadgroup);
    float v = 0;
    for (int t = sg; t < T; t += 8) {
        const float d = mel[t * 128 + b] - mean;
        v += d * d;
    }
    part[sg][lane] = v;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (sg == 0) {
        float var = 0;
        _Pragma("unroll")
        for (int g = 0; g < 8; ++g) var += part[g][lane];
        stats[b] = float2(mean, 1.0f / (sqrt(var / (T - 1)) + eps));
    }
}

// First conv: 1 -> 256 channels, then SiLU, over the normalised features ((mel - mean) * inv per bin).
// Weights transposed to [9][256]; each TG loads a 3x9 normalised patch once and computes 4 frequency outputs.
// mel: float [T][128] -> y: half [T1][64][256].
kernel void sub_conv0(device const float *mel [[buffer(0)]],
                      device const float *w [[buffer(1)]],
                      device const float *b [[buffer(2)]],
                      device half *y [[buffer(3)]],
                      constant int2 &dims [[buffer(4)]],  // (T, T1)
                      device const float2 *stats [[buffer(5)]],
                      uint3 tg [[threadgroup_position_in_grid]],
                      uint tid [[thread_index_in_threadgroup]])
{
    const int c = tid, f0 = tg.y * 4, t = tg.z;
    if (t >= dims.y) return;
    threadgroup float patch[3][9];
    if (tid < 27) {
        const int dt = tid / 9, df = tid % 9;
        const int ti = 2 * t + dt - 1, fi = 2 * f0 + df - 1;
        patch[dt][df] = (ti >= 0 && ti < dims.x && fi >= 0 && fi < 128)
            ? (mel[ti * 128 + fi] - stats[fi].x) * stats[fi].y : 0.0f;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const float bc = b[c];
    float wk[9];
    _Pragma("unroll")
    for (int k = 0; k < 9; ++k) wk[k] = w[k * 256 + c];
    _Pragma("unroll")
    for (int u = 0; u < 4; ++u) {
        const int f = f0 + u;
        float acc = bc;
        _Pragma("unroll")
        for (int dt = 0; dt < 3; ++dt) {
            _Pragma("unroll")
            for (int df = 0; df < 3; ++df) acc += wk[dt * 3 + df] * patch[dt][2 * u + df];
        }
        y[(t * 64 + f) * 256 + c] = half(silu(acc));
    }
}

// Depthwise 3x3 stride-2 conv (weights [9][256]), no activation (pointwise conv after it applies SiLU).
// Each thread computes 4 frequency outputs to reuse weights and overlapping input columns.
// x: half [Ti][Fi][256] -> y: half [To][Fi/2][256]. dims = (Ti, To, Fi).
kernel void sub_dw(device const half *x [[buffer(0)]],
                   device const float *w [[buffer(1)]],
                   device const float *b [[buffer(2)]],
                   device half *y [[buffer(3)]],
                   constant int3 &dims [[buffer(4)]],
                   uint3 tg [[threadgroup_position_in_grid]],
                   uint tid [[thread_index_in_threadgroup]])
{
    const int c = tid, f0 = tg.y * 4, t = tg.z;
    const int Ti = dims.x, To = dims.y, Fi = dims.z, Fo = Fi / 2;
    if (t >= To || f0 >= Fo) return;
    const float bc = b[c];
    float wk[9];
    _Pragma("unroll")
    for (int k = 0; k < 9; ++k) wk[k] = w[k * 256 + c];
    float acc[4] = { bc, bc, bc, bc };
    _Pragma("unroll")
    for (int dt = 0; dt < 3; ++dt) {
        const int ti = 2 * t + dt - 1;
        if (ti < 0 || ti >= Ti) continue;
        float row[9];
        _Pragma("unroll")
        for (int df = 0; df < 9; ++df) {
            const int fi = 2 * f0 + df - 1;
            row[df] = (fi >= 0 && fi < Fi) ? float(x[(ti * Fi + fi) * 256 + c]) : 0.0f;
        }
        _Pragma("unroll")
        for (int u = 0; u < 4; ++u) {
            acc[u] += wk[dt * 3 + 0] * row[2 * u + 0]
                    + wk[dt * 3 + 1] * row[2 * u + 1]
                    + wk[dt * 3 + 2] * row[2 * u + 2];
        }
    }
    _Pragma("unroll")
    for (int u = 0; u < 4; ++u) y[(t * Fo + (f0 + u)) * 256 + c] = half(acc[u]);
}

// ---------------------------------------------------------------------------------------------------------------------
// Decoder per-token kernels.
// ---------------------------------------------------------------------------------------------------------------------

// x[row] (float [M][1024]) = embedding of the token at that row's position. M x 1024 threads.
kernel void dec_embed(device const half *E [[buffer(0)]],
                      device const int *tokens [[buffer(1)]],
                      device float *x [[buffer(2)]],
                      device const DecState *st [[buffer(3)]],
                      constant int &M [[buffer(4)]],
                      uint i [[thread_position_in_grid]])
{
    if (st->done) return;
    const int row = i / 1024, d = i % 1024;
    x[i] = float(E[tokens[st->pos - (M - 1) + row] * 1024 + d]);
}

// RMSNorm of one 128-wide head (weight w), then RoPE at `pos`, by one simdgroup: lane holds dimensions lane + 32 i.
// Rotate-half partner of x[0] is x[2] and of x[1] is x[3] in the same lane — zero threadgroup memory or barrier!
inline void norm_rope128(device const half *v, device const float *w, device const float2 *cosSin,
                         int pos, float eps, uint lane, thread float *x)
{
    constexpr int HD = 128, PER = 4, HALF = 64;
    float ss = 0;
    _Pragma("unroll")
    for (int i = 0; i < PER; ++i) { x[i] = float(v[lane + 32 * i]); ss += x[i] * x[i]; }
    const float r = rsqrt(simd_sum(ss) / HD + eps);
    _Pragma("unroll")
    for (int i = 0; i < PER; ++i) x[i] *= r * w[lane + 32 * i];
    const device float2 *cs = cosSin + pos * HALF;
    const float2 cs0 = cs[lane];
    const float2 cs1 = cs[lane + 32];
    const float x0 = x[0], x1 = x[1], x2 = x[2], x3 = x[3];
    x[0] = x0 * cs0.x - x2 * cs0.y;
    x[1] = x1 * cs1.x - x3 * cs1.y;
    x[2] = x2 * cs0.x + x0 * cs0.y;
    x[3] = x3 * cs1.x + x1 * cs1.y;
}

// Q and K per-head norm + RoPE at each row's position; K and V written to the cache there (the prompt step; later steps
// do this inside dec_self_attn_one).
// qkv: half [M][2048] = q (8 x 128) | k (4 x 128) | v (4 x 128). cache: half [4][maxLen][128]. Grid (12, M) x 32.
kernel void dec_prep(device half *qkv [[buffer(0)]],
                     device const float *qw [[buffer(1)]],
                     device const float *kw [[buffer(2)]],
                     device const float2 *cosSin [[buffer(3)]],
                     device half *cacheK [[buffer(4)]],
                     device half *cacheV [[buffer(5)]],
                     device const DecState *st [[buffer(6)]],
                     constant float &eps [[buffer(7)]],
                     constant int &M [[buffer(8)]],
                     uint2 tg [[threadgroup_position_in_grid]],
                     uint lane [[thread_index_in_simdgroup]])
{
    if (st->done) return;
    constexpr int HD = 128, PER = 4;
    const int h = tg.x, row = tg.y, pos = st->pos - (M - 1) + row;
    const bool isQ = h < 8;
    device half *base = qkv + row * 2048;
    device half *v = base + (isQ ? h * HD : 1024 + (h - 8) * HD);
    float x[PER];
    norm_rope128(v, isQ ? qw : kw, cosSin, pos, eps, lane, x);
    if (isQ) {
        for (int i = 0; i < PER; ++i) v[lane + 32 * i] = half(x[i]);
    } else {
        const int kvh = h - 8;
        device half *ck = cacheK + (kvh * st->maxLen + pos) * HD;
        device half *cv = cacheV + (kvh * st->maxLen + pos) * HD;
        device const half *vv = base + 1536 + kvh * HD;
        for (int i = 0; i < PER; ++i) { ck[lane + 32 * i] = half(x[i]); cv[lane + 32 * i] = vv[lane + 32 * i]; }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Decoder attention for one query and one head (head_dim 128), by a whole threadgroup of NSG simdgroups: each
// simdgroup takes every NSG-th block of 4 keys, its lanes split the 128 dimensions (4 each, so every key row is one
// coalesced 256-byte read), and keeps its own online softmax; the partial results are merged in threadgroup memory.
// `q` (threadgroup, 128 floats) is already scaled by rsqrt(128) * M_LOG2E_F. Thread t < 128 returns output dimension t.
// ---------------------------------------------------------------------------------------------------------------------

constant float ATTN_SCALE_LOG2 = 0.08838834764831844f * M_LOG2E_F;

template <int NSG>
inline float attend_dec(threadgroup const float *q, device const half *K, device const half *V, int stride, int nkeys,
                        uint tid, uint lane, uint sg, threadgroup float *red)
{
    const float4 qv = *(threadgroup const float4 *)(q + lane * 4);
    float m = -1e30f, l = 0;
    float4 o = 0;
    for (int j0 = sg * 4; j0 < nkeys; j0 += NSG * 4) {
        float s[4];
        half4 v[4];
        _Pragma("unroll")
        for (int u = 0; u < 4; ++u) {
            const int j = min(j0 + u, nkeys - 1);
            s[u] = dot(float4(*(device const half4 *)(K + j * stride + lane * 4)), qv);
            v[u] = *(device const half4 *)(V + j * stride + lane * 4);
        }
        _Pragma("unroll")
        for (int u = 0; u < 4; ++u) s[u] = j0 + u < nkeys ? simd_sum(s[u]) : -1e30f;
        const float mn = max(m, max(max(s[0], s[1]), max(s[2], s[3])));
        const float corr = exp2(m - mn);
        l *= corr;
        o *= corr;
        _Pragma("unroll")
        for (int u = 0; u < 4; ++u) {
            const float pk = exp2(s[u] - mn);
            l += pk;
            o += pk * float4(v[u]);
        }
        m = mn;
    }
    // red: [NSG][128] partial outputs, then NSG maxima and NSG sums
    threadgroup float *rm = red + NSG * 128, *rl = rm + NSG;
    *(threadgroup float4 *)(red + sg * 128 + lane * 4) = o;
    if (lane == 0) { rm[sg] = m; rl[sg] = l; }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (sg == 0) {
        const float my_m = lane < NSG ? rm[lane] : -1e30f;
        const float my_l = lane < NSG ? rl[lane] : 0.0f;
        const float M = simd_max(my_m);
        const float w = lane < NSG ? exp2(my_m - M) : 0.0f;
        const float L = simd_sum(w * my_l);
        if (lane < NSG) rm[lane] = w / L;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (tid >= 128) return 0;
    float acc = 0;
    _Pragma("unroll")
    for (int g = 0; g < NSG; ++g) acc += rm[g] * red[g * 128 + tid];
    return acc;
}

// Causal self-attention for each row over the cache up to its own position (grouped: head h reads KV head h / 2).
// Grid (8 heads, M rows) x NSG simdgroups.
template <int NSG>
kernel void dec_self_attn_t(device const half *qkv [[buffer(0)]],
                            device const half *cacheK [[buffer(1)]],
                            device const half *cacheV [[buffer(2)]],
                            device half *out [[buffer(3)]],
                            device const DecState *st [[buffer(4)]],
                            constant int &M [[buffer(5)]],
                            uint2 tg [[threadgroup_position_in_grid]],
                            uint tid [[thread_index_in_threadgroup]],
                            uint lane [[thread_index_in_simdgroup]],
                            uint sg [[simdgroup_index_in_threadgroup]])
{
    if (st->done) return;
    constexpr int HD = 128;
    threadgroup float q[HD];
    threadgroup float red[NSG * (HD + 2)];
    const int h = tg.x, row = tg.y, pos = st->pos - (M - 1) + row;
    if (tid < HD) q[tid] = float(qkv[row * 2048 + h * HD + tid]) * ATTN_SCALE_LOG2;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const int kvh = h / 2;
    const float o = attend_dec<NSG>(q, cacheK + kvh * st->maxLen * HD, cacheV + kvh * st->maxLen * HD, HD, pos + 1, tid, lane, sg, red);
    if (tid < HD) out[row * 1024 + h * HD + tid] = half(o);
}

// One-token step: dec_prep and dec_self_attn in one kernel (grid 8 x NSG simdgroups).
template <int NSG>
kernel void dec_self_attn_one_t(device const half *qkv [[buffer(0)]],
                                device const float *qw [[buffer(1)]],
                                device const float *kw [[buffer(2)]],
                                device const float2 *cosSin [[buffer(3)]],
                                device half *cacheK [[buffer(4)]],
                                device half *cacheV [[buffer(5)]],
                                device const DecState *st [[buffer(6)]],
                                constant float &eps [[buffer(7)]],
                                device half *out [[buffer(8)]],
                                uint h [[threadgroup_position_in_grid]],
                                uint tid [[thread_index_in_threadgroup]],
                                uint lane [[thread_index_in_simdgroup]],
                                uint sg [[simdgroup_index_in_threadgroup]])
{
    if (st->done) return;
    constexpr int HD = 128, PER = 4;
    threadgroup float q[HD];
    threadgroup float red[NSG * (HD + 2)];
    const int pos = st->pos, kvh = h / 2;
    device half *ck = cacheK + kvh * st->maxLen * HD, *cv = cacheV + kvh * st->maxLen * HD;
    float x[PER];
    if (sg == 0) {
        norm_rope128(qkv + h * HD, qw, cosSin, pos, eps, lane, x);
        for (int i = 0; i < PER; ++i) q[lane + 32 * i] = x[i] * ATTN_SCALE_LOG2;
    } else if (sg == 1) {
        norm_rope128(qkv + 1024 + kvh * HD, kw, cosSin, pos, eps, lane, x);
        for (int i = 0; i < PER; ++i) ck[pos * HD + lane + 32 * i] = half(x[i]);
    } else if (sg == 2) {
        for (int i = 0; i < PER; ++i) cv[pos * HD + lane + 32 * i] = qkv[1536 + kvh * HD + lane + 32 * i];
    }
    threadgroup_barrier(mem_flags::mem_device | mem_flags::mem_threadgroup);
    const float o = attend_dec<NSG>(q, ck, cv, HD, pos + 1, tid, lane, sg, red);
    if (tid < HD) out[h * HD + tid] = half(o);
}

// Cross-attention for each row: q-norm, then attention over the encoder's keys and values.
// kv: half [2 * H][maxT3][128] = K [H][maxT3][128] then V [H][maxT3][128], stride 128 between frames.
// Grid (8 heads, M rows) x NSG simdgroups.
template <int NSG>
kernel void dec_cross_attn_t(device const half *qin [[buffer(0)]],
                             device const float *qw [[buffer(1)]],
                             device const half *kv [[buffer(2)]],
                             device half *out [[buffer(3)]],
                             device const DecState *st [[buffer(4)]],
                             constant int &S [[buffer(5)]],
                             constant float &eps [[buffer(6)]],
                             constant int &maxT3 [[buffer(7)]],
                             uint2 tg [[threadgroup_position_in_grid]],
                             uint tid [[thread_index_in_threadgroup]],
                             uint lane [[thread_index_in_simdgroup]],
                             uint sg [[simdgroup_index_in_threadgroup]])
{
    if (st->done) return;
    constexpr int HD = 128;
    threadgroup float4 q4[32];
    threadgroup float red[NSG * (HD + 2)];
    const int h = tg.x, row = tg.y;
    if (sg == 0) {
        const float4 xv = float4(*(device const half4 *)(qin + row * 1024 + h * HD + lane * 4));
        const float r = rsqrt(simd_sum(dot(xv, xv)) / HD + eps) * ATTN_SCALE_LOG2;
        q4[lane] = xv * r * *(device const float4 *)(qw + lane * 4);
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const float o = attend_dec<NSG>((threadgroup const float *)q4, kv + size_t(h) * maxT3 * 128, kv + size_t(8 + h) * maxT3 * 128, 128, S, tid, lane, sg, red);
    if (tid < HD) out[row * 1024 + h * HD + tid] = half(o);
}

template [[host_name("dec_self_attn")]] kernel void dec_self_attn_t<4>(device const half *, device const half *, device const half *, device half *, device const DecState *, constant int &, uint2, uint, uint, uint);
template [[host_name("dec_self_attn_one")]] kernel void dec_self_attn_one_t<8>(device const half *, device const float *, device const float *, device const float2 *, device half *, device half *, device const DecState *, constant float &, device half *, uint, uint, uint, uint);
template [[host_name("dec_cross_attn")]] kernel void dec_cross_attn_t<8>(device const half *, device const float *, device const half *, device half *, device const DecState *, constant int &, constant float &, constant int &, uint2, uint, uint, uint);

// Fused per-head RMSNorm of cross-attention K + transpose into head-first contiguous [L][2*H][maxT3][128] layout.
// src: half [T3][L * 2 * H * 128] (from merged cross.kv.w GEMM). Grid (T3, L) x (32 * H) threads (1 simdgroup per head).
struct CrossKVParams {
    int T3, maxT3, L, H;
    float eps;
};

kernel void cross_kv_norm_transpose(device const half *src [[buffer(0)]],
                                    device const float *kn [[buffer(1)]],
                                    device half *dst [[buffer(2)]],
                                    constant CrossKVParams &p [[buffer(3)]],
                                    uint2 tg [[threadgroup_position_in_grid]],
                                    uint lane [[thread_index_in_simdgroup]],
                                    uint sg [[simdgroup_index_in_threadgroup]])
{
    constexpr int HD = 128;
    const int t = tg.x, l = tg.y, h = sg;
    if (t >= p.T3 || l >= p.L || h >= p.H) return;
    const size_t srcBase = (size_t(t) * p.L + l) * (2 * p.H * HD);
    const device half4 *kIn = (const device half4 *)(src + srcBase + h * HD);
    const device half4 *vIn = (const device half4 *)(src + srcBase + (p.H + h) * HD);
    const device float4 *w = (const device float4 *)(kn + l * HD);
    float4 kv = float4(kIn[lane]);
    const half4 vv = vIn[lane];
    const float r = rsqrt(simd_sum(dot(kv, kv)) / float(HD) + p.eps);
    kv *= r * w[lane];
    const size_t dstLayer = size_t(l) * 2 * p.H * p.maxT3 * HD;
    device half4 *kOut = (device half4 *)(dst + dstLayer + size_t(h) * p.maxT3 * HD + size_t(t) * HD);
    device half4 *vOut = (device half4 *)(dst + dstLayer + size_t(p.H + h) * p.maxT3 * HD + size_t(t) * HD);
    kOut[lane] = half4(kv);
    vOut[lane] = vv;
}

struct DispatchIndirectArgs {
    uint x, y, z;
};

// End of a step: reduces partial ArgmaxPairs from lm_head, writes tokens[pos + 1]; then either `done` (EOS or maxLen)
// or pos + 1 with that token's embedding loaded into x (row 0) for the next step. 256 threads (float4/half4 copy).
// When indirectArgs is bound (buffer(6)), finishing zeroes its threadgroup counts so any already-queued idle steps
// dispatch 0 threadgroups in hardware.
kernel void dec_next(device const ArgmaxPair *pairs [[buffer(0)]],
                     device int *tokens [[buffer(1)]],
                     device DecState *st [[buffer(2)]],
                     constant int &numPairs [[buffer(3)]],
                     device const half *E [[buffer(4)]],
                     device float *x [[buffer(5)]],
                     device DispatchIndirectArgs *indirectArgs [[buffer(6)]],
                     constant int &numIndirect [[buffer(7)]],
                     uint tid [[thread_position_in_threadgroup]],
                     uint lane [[thread_index_in_simdgroup]],
                     uint sg [[simdgroup_index_in_threadgroup]])
{
    if (st->done) return;
    threadgroup float bv[8];
    threadgroup int bi[8];
    threadgroup int next, finished = 0;
    const int pos = st->pos;
    float best = -INFINITY;
    int idx = 0x7FFFFFFF;
    for (int i = tid; i < numPairs; i += 256) {
        const ArgmaxPair ap = pairs[i];
        if (ap.val > best || (ap.val == best && ap.idx < idx)) { best = ap.val; idx = ap.idx; }
    }
    for (int off = 16; off > 0; off >>= 1) {
        const float ov = simd_shuffle_down(best, off);
        const int oi = simd_shuffle_down(idx, off);
        if (ov > best || (ov == best && oi < idx)) { best = ov; idx = oi; }
    }
    if (lane == 0) { bv[sg] = best; bi[sg] = idx; }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (sg == 0) {
        best = lane < 8 ? bv[lane] : -INFINITY;
        idx = lane < 8 ? bi[lane] : 0x7FFFFFFF;
        for (int off = 4; off > 0; off >>= 1) {
            const float ov = simd_shuffle_down(best, off);
            const int oi = simd_shuffle_down(idx, off);
            if (ov > best || (ov == best && oi < idx)) { best = ov; idx = oi; }
        }
        if (lane == 0) {
            tokens[pos + 1] = idx;
            next = idx;
            finished = idx == st->eos || pos + 2 >= st->maxLen;
        }
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (finished) {
        if (tid == 0) st->done = 1;
        if (int(tid) < numIndirect) {
            indirectArgs[tid] = { 0, 0, 0 };
        }
        return;
    }
    ((device float4 *)x)[tid] = float4(((device const half4 *)(E + next * 1024))[tid]);
    if (tid == 0) st->pos = pos + 1;
}
