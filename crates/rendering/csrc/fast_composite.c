#include <math.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
#define CAP_X86_64 1
#else
#define CAP_X86_64 0
#endif

#if defined(__aarch64__) || defined(_M_ARM64)
#include <arm_neon.h>
#define CAP_AARCH64 1
#else
#define CAP_AARCH64 0
#endif

#if CAP_X86_64 && (defined(__GNUC__) || defined(__clang__))
#define CAP_TARGET_AVX2 __attribute__((target("avx2")))
static inline int cap_has_avx2(void) {
    return __builtin_cpu_supports("avx2");
}
#else
#define CAP_TARGET_AVX2
static inline int cap_has_avx2(void) {
    return 0;
}
#endif

enum {
    CAP_SRC_NONE = 0,
    CAP_SRC_NV12 = 1,
    CAP_SRC_YUV420P = 2,
    CAP_SRC_RGBA = 3
};

enum {
    CAP_BG_SOLID = 0,
    CAP_BG_GRADIENT = 1,
    CAP_BG_IMAGE = 2
};

enum {
    CAP_RING_ROWS = 16,
    CAP_RING_MASK = CAP_RING_ROWS - 1
};

enum {
    CAP_SAMPLE_BILINEAR = 0,
    CAP_SAMPLE_BOX4 = 1,
    CAP_SAMPLE_UPSCALE = 2,
    CAP_SAMPLE_SHRINK_RING = 3
};

typedef struct {
    uint32_t mode;
    uint8_t solid_rgba[4];
    float start_rgba[4];
    float end_rgba[4];
    float angle_deg;
    const uint8_t *image_rgba;
    uint32_t image_stride;
} CapFastBg;

typedef struct {
    uint32_t format;
    uint32_t yuv_bt709;
    uint32_t src_w;
    uint32_t src_h;
    const uint8_t *plane0;
    uint32_t stride0;
    const uint8_t *plane1;
    uint32_t stride1;
    const uint8_t *plane2;
    uint32_t stride2;

    float crop_bounds[4];
    float target_bounds[4];
    float target_size[2];
    float frame_size[2];
    float rounding_px;
    float rounding_type;
    float corner_radii[4];
    float mirror_x;
    float shadow;
    float shadow_size;
    float shadow_opacity;
    float shadow_blur;
    float opacity;
    float border_enabled;
    float border_width;
    float border_color[4];
} CapFastCard;

typedef struct {
    uint32_t active;
    const uint8_t *rgba;
    uint32_t width;
    uint32_t height;
    float position_size[4];
    float screen_bounds[4];
    float opacity;
    float rotation_rad;
    float blur_uv[2];
    uint32_t path_kernel;
} CapFastCursor;

static inline uint8_t clamp_u8_i32(int32_t v) {
    if (v < 0) return 0;
    if (v > 255) return 255;
    return (uint8_t)v;
}

static inline uint8_t f32_to_u8(float v) {
    if (v <= 0.0f) return 0;
    if (v >= 1.0f) return 255;
    return (uint8_t)(v * 255.0f + 0.5f);
}

static inline float clampf(float v, float lo, float hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static inline float smoothstep_f32(float edge0, float edge1, float x) {
    float denom = edge1 - edge0;
    float t = (denom != 0.0f) ? clampf((x - edge0) / denom, 0.0f, 1.0f)
                              : (x >= edge1 ? 1.0f : 0.0f);
    return t * t * (3.0f - 2.0f * t);
}

static inline int32_t clamp_i32(int32_t v, int32_t lo, int32_t hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

/* ---------------- YUV source row conversion (into L1/L2 ring) ---------------- */

static void yuv_row_to_rgba_scalar(
    const CapFastCard *card,
    uint32_t sy,
    uint32_t x0,
    uint32_t x1,
    uint8_t *dst_rgba
) {
    const int32_t rv = card->yuv_bt709 ? 459 : 409;
    const int32_t gu = card->yuv_bt709 ? 55 : 100;
    const int32_t gv = card->yuv_bt709 ? 136 : 208;
    const int32_t bu = card->yuv_bt709 ? 541 : 516;

    const uint8_t *y_row = card->plane0 + (size_t)sy * card->stride0;
    const uint32_t cy = sy >> 1;

    if (card->format == CAP_SRC_NV12) {
        const uint8_t *uv_row = card->plane1 + (size_t)cy * card->stride1;
        uint32_t x = x0;
        for (; x + 1 < x1; x += 2) {
            int32_t d = (int32_t)uv_row[x] - 128;
            int32_t e = (int32_t)uv_row[x + 1] - 128;
            int32_t r_add = rv * e + 128;
            int32_t g_add = -gu * d - gv * e + 128;
            int32_t b_add = bu * d + 128;

            int32_t l0 = 298 * ((int32_t)y_row[x] - 16);
            int32_t l1 = 298 * ((int32_t)y_row[x + 1] - 16);
            uint8_t *p = dst_rgba + (size_t)x * 4;
            p[0] = clamp_u8_i32((l0 + r_add) >> 8);
            p[1] = clamp_u8_i32((l0 + g_add) >> 8);
            p[2] = clamp_u8_i32((l0 + b_add) >> 8);
            p[3] = 255;
            p[4] = clamp_u8_i32((l1 + r_add) >> 8);
            p[5] = clamp_u8_i32((l1 + g_add) >> 8);
            p[6] = clamp_u8_i32((l1 + b_add) >> 8);
            p[7] = 255;
        }
        if (x < x1) {
            uint32_t uv_x = (x & ~1u);
            int32_t d = (int32_t)uv_row[uv_x] - 128;
            int32_t e = (int32_t)uv_row[uv_x + 1] - 128;
            int32_t l0 = 298 * ((int32_t)y_row[x] - 16);
            uint8_t *p = dst_rgba + (size_t)x * 4;
            p[0] = clamp_u8_i32((l0 + rv * e + 128) >> 8);
            p[1] = clamp_u8_i32((l0 - gu * d - gv * e + 128) >> 8);
            p[2] = clamp_u8_i32((l0 + bu * d + 128) >> 8);
            p[3] = 255;
        }
    } else {
        const uint8_t *u_row = card->plane1 + (size_t)cy * card->stride1;
        const uint8_t *v_row = card->plane2 + (size_t)cy * card->stride2;
        uint32_t x = x0;
        for (; x + 1 < x1; x += 2) {
            uint32_t cx = x >> 1;
            int32_t d = (int32_t)u_row[cx] - 128;
            int32_t e = (int32_t)v_row[cx] - 128;
            int32_t r_add = rv * e + 128;
            int32_t g_add = -gu * d - gv * e + 128;
            int32_t b_add = bu * d + 128;

            int32_t l0 = 298 * ((int32_t)y_row[x] - 16);
            int32_t l1 = 298 * ((int32_t)y_row[x + 1] - 16);
            uint8_t *p = dst_rgba + (size_t)x * 4;
            p[0] = clamp_u8_i32((l0 + r_add) >> 8);
            p[1] = clamp_u8_i32((l0 + g_add) >> 8);
            p[2] = clamp_u8_i32((l0 + b_add) >> 8);
            p[3] = 255;
            p[4] = clamp_u8_i32((l1 + r_add) >> 8);
            p[5] = clamp_u8_i32((l1 + g_add) >> 8);
            p[6] = clamp_u8_i32((l1 + b_add) >> 8);
            p[7] = 255;
        }
        if (x < x1) {
            uint32_t cx = x >> 1;
            int32_t d = (int32_t)u_row[cx] - 128;
            int32_t e = (int32_t)v_row[cx] - 128;
            int32_t l0 = 298 * ((int32_t)y_row[x] - 16);
            uint8_t *p = dst_rgba + (size_t)x * 4;
            p[0] = clamp_u8_i32((l0 + rv * e + 128) >> 8);
            p[1] = clamp_u8_i32((l0 - gu * d - gv * e + 128) >> 8);
            p[2] = clamp_u8_i32((l0 + bu * d + 128) >> 8);
            p[3] = 255;
        }
    }
}

#if CAP_X86_64
CAP_TARGET_AVX2
static void yuv_row_to_rgba_avx2(
    const CapFastCard *card,
    uint32_t sy,
    uint32_t x0,
    uint32_t x1,
    uint8_t *dst_rgba
) {
    const __m256i v_y_bias = _mm256_set1_epi32(16);
    const __m256i v_c_bias = _mm256_set1_epi32(128);
    const __m256i v_298 = _mm256_set1_epi32(298);
    const __m256i v_rv = _mm256_set1_epi32(card->yuv_bt709 ? 459 : 409);
    const __m256i v_gu = _mm256_set1_epi32(card->yuv_bt709 ? 55 : 100);
    const __m256i v_gv = _mm256_set1_epi32(card->yuv_bt709 ? 136 : 208);
    const __m256i v_bu = _mm256_set1_epi32(card->yuv_bt709 ? 541 : 516);
    const __m256i v_zero = _mm256_setzero_si256();
    const __m256i v_255 = _mm256_set1_epi32(255);
    const __m256i v_alpha = _mm256_set1_epi32((int32_t)0xFF000000u);

    const uint8_t *y_row = card->plane0 + (size_t)sy * card->stride0;
    const uint32_t cy = sy >> 1;
    uint32_t x = x0;

    if (card->format == CAP_SRC_NV12) {
        const uint8_t *uv_row = card->plane1 + (size_t)cy * card->stride1;
        const __m128i shuf_u = _mm_setr_epi8(0, 0, 2, 2, 4, 4, 6, 6, -1, -1, -1, -1, -1, -1, -1, -1);
        const __m128i shuf_v = _mm_setr_epi8(1, 1, 3, 3, 5, 5, 7, 7, -1, -1, -1, -1, -1, -1, -1, -1);
        for (; x + 8 <= x1; x += 8) {
            __m128i y8 = _mm_loadl_epi64((const __m128i *)(y_row + x));
            __m256i y32 = _mm256_sub_epi32(_mm256_cvtepu8_epi32(y8), v_y_bias);
            __m256i luma = _mm256_mullo_epi32(y32, v_298);

            __m128i uv8 = _mm_loadl_epi64((const __m128i *)(uv_row + x));
            __m256i d = _mm256_sub_epi32(_mm256_cvtepu8_epi32(_mm_shuffle_epi8(uv8, shuf_u)), v_c_bias);
            __m256i e = _mm256_sub_epi32(_mm256_cvtepu8_epi32(_mm_shuffle_epi8(uv8, shuf_v)), v_c_bias);

            __m256i r = _mm256_srai_epi32(_mm256_add_epi32(_mm256_add_epi32(luma, _mm256_mullo_epi32(v_rv, e)), v_c_bias), 8);
            __m256i g_chr = _mm256_add_epi32(_mm256_mullo_epi32(v_gu, d), _mm256_mullo_epi32(v_gv, e));
            __m256i g = _mm256_srai_epi32(_mm256_add_epi32(_mm256_sub_epi32(luma, g_chr), v_c_bias), 8);
            __m256i b = _mm256_srai_epi32(_mm256_add_epi32(_mm256_add_epi32(luma, _mm256_mullo_epi32(v_bu, d)), v_c_bias), 8);

            r = _mm256_min_epi32(_mm256_max_epi32(r, v_zero), v_255);
            g = _mm256_min_epi32(_mm256_max_epi32(g, v_zero), v_255);
            b = _mm256_min_epi32(_mm256_max_epi32(b, v_zero), v_255);

            __m256i rgba = _mm256_or_si256(
                _mm256_or_si256(r, _mm256_slli_epi32(g, 8)),
                _mm256_or_si256(_mm256_slli_epi32(b, 16), v_alpha)
            );
            _mm256_storeu_si256((__m256i *)(dst_rgba + (size_t)x * 4), rgba);
        }
    } else {
        const uint8_t *u_row = card->plane1 + (size_t)cy * card->stride1;
        const uint8_t *v_row = card->plane2 + (size_t)cy * card->stride2;
        const __m128i shuf_dup = _mm_setr_epi8(0, 0, 1, 1, 2, 2, 3, 3, -1, -1, -1, -1, -1, -1, -1, -1);
        for (; x + 8 <= x1; x += 8) {
            __m128i y8 = _mm_loadl_epi64((const __m128i *)(y_row + x));
            __m256i y32 = _mm256_sub_epi32(_mm256_cvtepu8_epi32(y8), v_y_bias);
            __m256i luma = _mm256_mullo_epi32(y32, v_298);

            uint32_t cx = x >> 1;
            int32_t u4_raw, v4_raw;
            memcpy(&u4_raw, u_row + cx, 4);
            memcpy(&v4_raw, v_row + cx, 4);
            __m128i u4 = _mm_cvtsi32_si128(u4_raw);
            __m128i v4 = _mm_cvtsi32_si128(v4_raw);
            __m256i d = _mm256_sub_epi32(_mm256_cvtepu8_epi32(_mm_shuffle_epi8(u4, shuf_dup)), v_c_bias);
            __m256i e = _mm256_sub_epi32(_mm256_cvtepu8_epi32(_mm_shuffle_epi8(v4, shuf_dup)), v_c_bias);

            __m256i r = _mm256_srai_epi32(_mm256_add_epi32(_mm256_add_epi32(luma, _mm256_mullo_epi32(v_rv, e)), v_c_bias), 8);
            __m256i g_chr = _mm256_add_epi32(_mm256_mullo_epi32(v_gu, d), _mm256_mullo_epi32(v_gv, e));
            __m256i g = _mm256_srai_epi32(_mm256_add_epi32(_mm256_sub_epi32(luma, g_chr), v_c_bias), 8);
            __m256i b = _mm256_srai_epi32(_mm256_add_epi32(_mm256_add_epi32(luma, _mm256_mullo_epi32(v_bu, d)), v_c_bias), 8);

            r = _mm256_min_epi32(_mm256_max_epi32(r, v_zero), v_255);
            g = _mm256_min_epi32(_mm256_max_epi32(g, v_zero), v_255);
            b = _mm256_min_epi32(_mm256_max_epi32(b, v_zero), v_255);

            __m256i rgba = _mm256_or_si256(
                _mm256_or_si256(r, _mm256_slli_epi32(g, 8)),
                _mm256_or_si256(_mm256_slli_epi32(b, 16), v_alpha)
            );
            _mm256_storeu_si256((__m256i *)(dst_rgba + (size_t)x * 4), rgba);
        }
    }

    if (x < x1) {
        yuv_row_to_rgba_scalar(card, sy, x, x1, dst_rgba);
    }
}
#endif

typedef struct {
    const CapFastCard *card;
    uint8_t *ring_mem;
    size_t row_bytes;
    uint32_t span_x0;
    uint32_t span_x1;
    int32_t cached_y[CAP_RING_ROWS];
    int use_avx2;
} CapRowCache;

static void row_cache_init(
    CapRowCache *cache,
    const CapFastCard *card,
    uint8_t *ring_mem,
    int use_avx2
) {
    cache->card = card;
    cache->ring_mem = ring_mem;
    cache->row_bytes = (size_t)card->src_w * 4;
    cache->use_avx2 = use_avx2;

    float scale_sx = (card->frame_size[0] > 0.0f) ? ((float)card->src_w / card->frame_size[0]) : 1.0f;
    int32_t cx0 = (int32_t)floorf(card->crop_bounds[0] * scale_sx) - 4;
    int32_t cx1 = (int32_t)ceilf(card->crop_bounds[2] * scale_sx) + 4;
    cx0 = clamp_i32(cx0, 0, (int32_t)card->src_w);
    cx1 = clamp_i32(cx1, 0, (int32_t)card->src_w);
    cx0 &= ~1;
    if (cx1 < (int32_t)card->src_w && (cx1 & 1)) cx1++;
    cache->span_x0 = (uint32_t)cx0;
    cache->span_x1 = (uint32_t)cx1;

    for (int i = 0; i < CAP_RING_ROWS; i++) {
        cache->cached_y[i] = -1;
    }
}

static inline const uint8_t *row_cache_get(CapRowCache *cache, int32_t sy) {
    const CapFastCard *card = cache->card;
    if (sy < 0) sy = 0;
    if (sy >= (int32_t)card->src_h) sy = (int32_t)card->src_h - 1;

    if (card->format == CAP_SRC_RGBA) {
        return card->plane0 + (size_t)sy * card->stride0;
    }

    int slot = sy & CAP_RING_MASK;
    uint8_t *row_ptr = cache->ring_mem + (size_t)slot * cache->row_bytes;
    if (cache->cached_y[slot] != sy) {
#if CAP_X86_64
        if (cache->use_avx2) {
            yuv_row_to_rgba_avx2(card, (uint32_t)sy, cache->span_x0, cache->span_x1, row_ptr);
        } else
#endif
        {
            yuv_row_to_rgba_scalar(card, (uint32_t)sy, cache->span_x0, cache->span_x1, row_ptr);
        }
        cache->cached_y[slot] = sy;
    }
    return row_ptr;
}

/* ---------------- Precomputed card geometry & sampling state ---------------- */

typedef struct {
    const CapFastCard *card;
    float center_x, center_y;
    float half_w, half_h;
    float inv_tw, inv_th;
    float shadow_size, shadow_opacity, shadow_blur;
    float safe_min_x, safe_max_x;
    float safe_min_y, safe_max_y;
    float crop_x0, crop_y0, crop_w, crop_h;
    int sample_mode;
    float box_reach_x, box_reach_y;
    float upscale_sharpness;
    float ring_near_x, ring_near_y;
    float ring_far_x, ring_far_y;
    float ring_center_weight;
    int bbox_x0, bbox_x1, bbox_y0, bbox_y1;
    int inner_x0, inner_x1, inner_y0, inner_y1;
    int has_opaque_interior;
    int is_unit_copy;
} CapCardPrep;

static void card_prepare(CapCardPrep *prep, const CapFastCard *card, uint32_t out_w, uint32_t out_h) {
    prep->card = card;
    float tx0 = card->target_bounds[0];
    float ty0 = card->target_bounds[1];
    float tx1 = card->target_bounds[2];
    float ty1 = card->target_bounds[3];
    prep->center_x = (tx0 + tx1) * 0.5f;
    prep->center_y = (ty0 + ty1) * 0.5f;
    prep->half_w = (tx1 - tx0) * 0.5f;
    prep->half_h = (ty1 - ty0) * 0.5f;
    prep->inv_tw = (card->target_size[0] > 0.0f) ? (1.0f / card->target_size[0]) : 0.0f;
    prep->inv_th = (card->target_size[1] > 0.0f) ? (1.0f / card->target_size[1]) : 0.0f;

    float min_frame = fminf(prep->half_w, prep->half_h);
    int shadow_en = card->shadow > 0.0f;
    float sh_str = card->shadow / 100.0f;
    prep->shadow_size = shadow_en ? sh_str * (card->shadow_size / 100.0f) * min_frame
                                  : sh_str * min_frame;
    prep->shadow_opacity = shadow_en ? sh_str * (card->shadow_opacity / 100.0f)
                                     : sh_str * 0.18f;
    prep->shadow_blur = shadow_en ? sh_str * (card->shadow_blur / 100.0f) * min_frame
                                  : sh_str * min_frame * 0.5f;

    float fw = card->frame_size[0];
    float fh = card->frame_size[1];
    prep->crop_x0 = card->crop_bounds[0];
    prep->crop_y0 = card->crop_bounds[1];
    prep->crop_w = card->crop_bounds[2] - card->crop_bounds[0];
    prep->crop_h = card->crop_bounds[3] - card->crop_bounds[1];
    prep->safe_min_x = card->crop_bounds[0] + 1.0f;
    prep->safe_max_x = card->crop_bounds[2] - 1.0f;
    prep->safe_min_y = card->crop_bounds[1] + 1.0f;
    prep->safe_max_y = card->crop_bounds[3] - 1.0f;
    if (prep->safe_max_x < prep->safe_min_x) {
        float m = 0.5f * (card->crop_bounds[0] + card->crop_bounds[2]);
        prep->safe_min_x = prep->safe_max_x = m;
    }
    if (prep->safe_max_y < prep->safe_min_y) {
        float m = 0.5f * (card->crop_bounds[1] + card->crop_bounds[3]);
        prep->safe_min_y = prep->safe_max_y = m;
    }
    /* Clamp to valid source texture coordinate space [0, src_w] x [0, src_h]. */
    float scale_sx = (fw > 0.0f) ? ((float)card->src_w / fw) : 1.0f;
    float scale_sy = (fh > 0.0f) ? ((float)card->src_h / fh) : 1.0f;
    prep->crop_x0 *= scale_sx;
    prep->crop_w *= scale_sx;
    prep->crop_y0 *= scale_sy;
    prep->crop_h *= scale_sy;
    prep->safe_min_x *= scale_sx;
    prep->safe_max_x *= scale_sx;
    prep->safe_min_y *= scale_sy;
    prep->safe_max_y *= scale_sy;

    float scale_ratio_x = (card->target_size[0] > 0.0f)
        ? ((card->crop_bounds[2] - card->crop_bounds[0]) / card->target_size[0])
        : 1.0f;
    float scale_ratio_y = (card->target_size[1] > 0.0f)
        ? ((card->crop_bounds[3] - card->crop_bounds[1]) / card->target_size[1])
        : 1.0f;
    float ratio = fmaxf(scale_ratio_x, scale_ratio_y);
    float up_x = (scale_ratio_x > 0.0f) ? (1.0f / scale_ratio_x) : 1.0f;
    float up_y = (scale_ratio_y > 0.0f) ? (1.0f / scale_ratio_y) : 1.0f;
    float upscale_ratio = fmaxf(up_x, up_y);

    prep->box_reach_x = scale_ratio_x * scale_sx * 0.25f;
    prep->box_reach_y = scale_ratio_y * scale_sy * 0.25f;
    prep->upscale_sharpness = fminf((upscale_ratio - 1.0f) * 0.25f, 0.45f);
    prep->ring_near_x = 0.0f;
    prep->ring_near_y = 0.0f;
    prep->ring_far_x = 0.0f;
    prep->ring_far_y = 0.0f;
    prep->ring_center_weight = 0.0f;

    if (ratio > 2.2f) {
        prep->sample_mode = CAP_SAMPLE_SHRINK_RING;
        float blend = smoothstep_f32(2.2f, 2.8f, ratio);
        float angle = (45.0f - 23.0f * blend) * (3.14159265358979323846f / 180.0f);
        float radius = 0.35355f + 0.09645f * blend;
        float fp_x = scale_ratio_x * scale_sx;
        float fp_y = scale_ratio_y * scale_sy;
        prep->ring_near_x = fp_x * (radius * sinf(angle));
        prep->ring_near_y = fp_y * (radius * sinf(angle));
        prep->ring_far_x = fp_x * (radius * cosf(angle));
        prep->ring_far_y = fp_y * (radius * cosf(angle));
        prep->ring_center_weight = 0.15f * blend;
    } else if (ratio > 1.1f) {
        prep->sample_mode = CAP_SAMPLE_BOX4;
    } else if (upscale_ratio > 1.05f) {
        prep->sample_mode = CAP_SAMPLE_UPSCALE;
    } else {
        prep->sample_mode = CAP_SAMPLE_BILINEAR;
    }

    float sh_reach = (prep->shadow_opacity > 0.0f)
        ? (prep->shadow_size + prep->shadow_blur + 2.0f)
        : 0.0f;
    float bd_reach = (card->border_enabled > 0.0f) ? (card->border_width + 3.0f) : 3.0f;
    float outer = fmaxf(sh_reach, bd_reach);
    prep->bbox_x0 = clamp_i32((int32_t)floorf(tx0 - outer), 0, (int32_t)out_w);
    prep->bbox_x1 = clamp_i32((int32_t)ceilf(tx1 + outer), 0, (int32_t)out_w);
    prep->bbox_y0 = clamp_i32((int32_t)floorf(ty0 - outer), 0, (int32_t)out_h);
    prep->bbox_y1 = clamp_i32((int32_t)ceilf(ty1 + outer), 0, (int32_t)out_h);

    float max_cr = fmaxf(
        fmaxf(card->corner_radii[0], card->corner_radii[1]),
        fmaxf(card->corner_radii[2], card->corner_radii[3])
    );
    float max_r = card->rounding_px * max_cr;
    int full_canvas =
        (card->rounding_px <= 0.0f) &&
        (card->border_enabled <= 0.0f) &&
        (tx0 <= 0.0f) && (ty0 <= 0.0f) &&
        (tx1 >= (float)out_w) && (ty1 >= (float)out_h);
    if (full_canvas) {
        prep->inner_x0 = 0;
        prep->inner_x1 = (int32_t)out_w;
        prep->inner_y0 = 0;
        prep->inner_y1 = (int32_t)out_h;
    } else {
        float margin = max_r + 3.0f;
        if (card->border_enabled > 0.0f) {
            margin += card->border_width;
        }
        prep->inner_x0 = clamp_i32((int32_t)ceilf(tx0 + margin), prep->bbox_x0, prep->bbox_x1);
        prep->inner_x1 = clamp_i32((int32_t)floorf(tx1 - margin), prep->inner_x0, prep->bbox_x1);
        prep->inner_y0 = clamp_i32((int32_t)ceilf(ty0 + margin), prep->bbox_y0, prep->bbox_y1);
        prep->inner_y1 = clamp_i32((int32_t)floorf(ty1 - margin), prep->inner_y0, prep->bbox_y1);
    }
    prep->has_opaque_interior =
        (card->opacity >= 0.9999f) &&
        (prep->inner_x1 > prep->inner_x0) &&
        (prep->inner_y1 > prep->inner_y0);

    prep->is_unit_copy =
        (prep->sample_mode == CAP_SAMPLE_BILINEAR) &&
        (card->mirror_x == 0.0f) &&
        (fabsf(prep->crop_w * prep->inv_tw - 1.0f) < 1e-4f) &&
        (fabsf(prep->crop_h * prep->inv_th - 1.0f) < 1e-4f);
}

/* ---------------- SDF & Coverage (matching composite-video-frame.wgsl) ---------------- */

static inline float corner_radius_for(const CapFastCard *card, float px, float py) {
    float mult;
    if (py < 0.0f) {
        mult = (px < 0.0f) ? card->corner_radii[0] : card->corner_radii[1];
    } else {
        mult = (px < 0.0f) ? card->corner_radii[2] : card->corner_radii[3];
    }
    return card->rounding_px * mult;
}

static inline float sdf_rounded_rect(float px, float py, float bx, float by, float r, float rounding_type) {
    float qx = fabsf(px) - bx + r;
    float qy = fabsf(py) - by + r;
    float ox = qx > 0.0f ? qx : 0.0f;
    float oy = qy > 0.0f ? qy : 0.0f;
    float outside_norm;
    if (rounding_type < 0.5f) {
        outside_norm = sqrtf(ox * ox + oy * oy);
    } else {
        float x2 = ox * ox;
        float y2 = oy * oy;
        outside_norm = sqrtf(sqrtf(x2 * x2 + y2 * y2));
    }
    float m = qx > qy ? qx : qy;
    return outside_norm + (m < 0.0f ? m : 0.0f) - r;
}

static inline float coverage_from_dist(float dist, float aa) {
    return clampf(1.0f - smoothstep_f32(-aa, aa, dist), 0.0f, 1.0f);
}

static inline float rounded_rect_coverage_fast(
    float px, float py, float bx, float by, float r, float rounding_type, float dist
) {
    if (dist <= -1.5f) return 1.0f;
    if (dist >= 1.5f) return 0.0f;
    float dx = sdf_rounded_rect(px + 1.0f, py, bx, by, r, rounding_type) - dist;
    float dy = sdf_rounded_rect(px, py + 1.0f, bx, by, r, rounding_type) - dist;
    float aa = fmaxf(fabsf(dx) + fabsf(dy), 1.0f);
    if (dist <= -aa) return 1.0f;
    if (dist >= aa) return 0.0f;
    float cov = 0.0f;
    cov += coverage_from_dist(sdf_rounded_rect(px - 0.25f, py - 0.25f, bx, by, r, rounding_type), aa);
    cov += coverage_from_dist(sdf_rounded_rect(px + 0.25f, py - 0.25f, bx, by, r, rounding_type), aa);
    cov += coverage_from_dist(sdf_rounded_rect(px - 0.25f, py + 0.25f, bx, by, r, rounding_type), aa);
    cov += coverage_from_dist(sdf_rounded_rect(px + 0.25f, py + 0.25f, bx, by, r, rounding_type), aa);
    return cov * 0.25f;
}

/* ---------------- Bilinear & multi-tap sampling ---------------- */

static inline void sample_bilinear_rgba(
    CapRowCache *cache,
    float sx,
    float sy,
    int32_t out_rgb[3]
) {
    const int32_t max_x = (int32_t)cache->card->src_w - 1;
    const int32_t max_y = (int32_t)cache->card->src_h - 1;
    float fx = sx - 0.5f;
    float fy = sy - 0.5f;
    if (fx < 0.0f) fx = 0.0f;
    if (fy < 0.0f) fy = 0.0f;
    if (fx > (float)max_x) fx = (float)max_x;
    if (fy > (float)max_y) fy = (float)max_y;

    int32_t x0 = (int32_t)fx;
    int32_t y0 = (int32_t)fy;
    int32_t x1 = (x0 < max_x) ? (x0 + 1) : max_x;
    int32_t y1 = (y0 < max_y) ? (y0 + 1) : max_y;
    int32_t wx = (int32_t)((fx - (float)x0) * 256.0f + 0.5f);
    int32_t wy = (int32_t)((fy - (float)y0) * 256.0f + 0.5f);
    int32_t iwx = 256 - wx;
    int32_t iwy = 256 - wy;

    const uint8_t *r0 = row_cache_get(cache, y0);
    const uint8_t *r1 = (y1 == y0) ? r0 : row_cache_get(cache, y1);
    const uint8_t *p00 = r0 + (size_t)x0 * 4;
    const uint8_t *p10 = r0 + (size_t)x1 * 4;
    const uint8_t *p01 = r1 + (size_t)x0 * 4;
    const uint8_t *p11 = r1 + (size_t)x1 * 4;

    for (int c = 0; c < 3; c++) {
        int32_t top = iwx * p00[c] + wx * p10[c];
        int32_t bot = iwx * p01[c] + wx * p11[c];
        out_rgb[c] = (iwy * top + wy * bot + 32768) >> 16;
    }
}

static inline void sample_card_pixel(
    const CapCardPrep *prep,
    CapRowCache *cache,
    float u,
    float v,
    uint8_t out_rgb[3]
) {
    if (prep->card->mirror_x != 0.0f) {
        u = 1.0f - u;
    }
    float sx = clampf(u * prep->crop_w + prep->crop_x0, prep->safe_min_x, prep->safe_max_x);
    float sy = clampf(v * prep->crop_h + prep->crop_y0, prep->safe_min_y, prep->safe_max_y);

    if (prep->sample_mode == CAP_SAMPLE_BILINEAR) {
        int32_t rgb[3];
        sample_bilinear_rgba(cache, sx, sy, rgb);
        out_rgb[0] = (uint8_t)rgb[0];
        out_rgb[1] = (uint8_t)rgb[1];
        out_rgb[2] = (uint8_t)rgb[2];
    } else if (prep->sample_mode == CAP_SAMPLE_BOX4) {
        float lx = clampf(sx - prep->box_reach_x, prep->safe_min_x, prep->safe_max_x);
        float rx = clampf(sx + prep->box_reach_x, prep->safe_min_x, prep->safe_max_x);
        float ty = clampf(sy - prep->box_reach_y, prep->safe_min_y, prep->safe_max_y);
        float by = clampf(sy + prep->box_reach_y, prep->safe_min_y, prep->safe_max_y);
        int32_t c0[3], c1[3], c2[3], c3[3];
        sample_bilinear_rgba(cache, lx, ty, c0);
        sample_bilinear_rgba(cache, rx, by, c1);
        sample_bilinear_rgba(cache, rx, ty, c2);
        sample_bilinear_rgba(cache, lx, by, c3);
        out_rgb[0] = (uint8_t)((c0[0] + c1[0] + c2[0] + c3[0] + 2) >> 2);
        out_rgb[1] = (uint8_t)((c0[1] + c1[1] + c2[1] + c3[1] + 2) >> 2);
        out_rgb[2] = (uint8_t)((c0[2] + c1[2] + c2[2] + c3[2] + 2) >> 2);
    } else if (prep->sample_mode == CAP_SAMPLE_UPSCALE) {
        int32_t cc[3], cl[3], cr[3], ct[3], cb[3];
        sample_bilinear_rgba(cache, sx, sy, cc);
        sample_bilinear_rgba(cache, clampf(sx - 1.0f, prep->safe_min_x, prep->safe_max_x), sy, cl);
        sample_bilinear_rgba(cache, clampf(sx + 1.0f, prep->safe_min_x, prep->safe_max_x), sy, cr);
        sample_bilinear_rgba(cache, sx, clampf(sy - 1.0f, prep->safe_min_y, prep->safe_max_y), ct);
        sample_bilinear_rgba(cache, sx, clampf(sy + 1.0f, prep->safe_min_y, prep->safe_max_y), cb);
        float sh = prep->upscale_sharpness;
        for (int i = 0; i < 3; i++) {
            float blur = (float)(cl[i] + cr[i] + ct[i] + cb[i]) * 0.25f;
            float val = (float)cc[i] + ((float)cc[i] - blur) * sh;
            out_rgb[i] = clamp_u8_i32((int32_t)lrintf(val));
        }
    } else {
        int32_t t0[3], t1[3], t2[3], t3[3], tc[3];
        sample_bilinear_rgba(
            cache,
            clampf(sx + prep->ring_near_x, prep->safe_min_x, prep->safe_max_x),
            clampf(sy + prep->ring_far_y, prep->safe_min_y, prep->safe_max_y),
            t0
        );
        sample_bilinear_rgba(
            cache,
            clampf(sx - prep->ring_far_x, prep->safe_min_x, prep->safe_max_x),
            clampf(sy + prep->ring_near_y, prep->safe_min_y, prep->safe_max_y),
            t1
        );
        sample_bilinear_rgba(
            cache,
            clampf(sx - prep->ring_near_x, prep->safe_min_x, prep->safe_max_x),
            clampf(sy - prep->ring_far_y, prep->safe_min_y, prep->safe_max_y),
            t2
        );
        sample_bilinear_rgba(
            cache,
            clampf(sx + prep->ring_far_x, prep->safe_min_x, prep->safe_max_x),
            clampf(sy - prep->ring_near_y, prep->safe_min_y, prep->safe_max_y),
            t3
        );
        sample_bilinear_rgba(cache, sx, sy, tc);
        float cw = prep->ring_center_weight;
        float rw = (1.0f - cw) * 0.25f;
        for (int i = 0; i < 3; i++) {
            float val = (float)(t0[i] + t1[i] + t2[i] + t3[i]) * rw + (float)tc[i] * cw;
            out_rgb[i] = clamp_u8_i32((int32_t)lrintf(val));
        }
    }
}

/* ---------------- Fast interior row loops (zero SDF, zero shadow, zero blend) ---------------- */

static inline void sample_row_pair_fixed_x(
    const uint8_t *r0,
    const uint8_t *r1,
    int32_t iwy,
    int32_t wy,
    int32_t max_x,
    float sx_f,
    int32_t out_rgb[3]
) {
    float fx = sx_f - 0.5f;
    if (fx < 0.0f) fx = 0.0f;
    if (fx > (float)max_x) fx = (float)max_x;
    int32_t x0 = (int32_t)fx;
    int32_t x1 = (x0 < max_x) ? (x0 + 1) : max_x;
    int32_t wx = (int32_t)((fx - (float)x0) * 256.0f + 0.5f);
    int32_t iwx = 256 - wx;
    const uint8_t *p00 = r0 + (size_t)x0 * 4;
    const uint8_t *p10 = r0 + (size_t)x1 * 4;
    const uint8_t *p01 = r1 + (size_t)x0 * 4;
    const uint8_t *p11 = r1 + (size_t)x1 * 4;
    out_rgb[0] = (iwy * (iwx * p00[0] + wx * p10[0]) + wy * (iwx * p01[0] + wx * p11[0]) + 32768) >> 16;
    out_rgb[1] = (iwy * (iwx * p00[1] + wx * p10[1]) + wy * (iwx * p01[1] + wx * p11[1]) + 32768) >> 16;
    out_rgb[2] = (iwy * (iwx * p00[2] + wx * p10[2]) + wy * (iwx * p01[2] + wx * p11[2]) + 32768) >> 16;
}

#if CAP_X86_64
static inline __m128i bilerp_rgba_u16_sse2(
    const uint8_t *r0,
    const uint8_t *r1,
    int32_t ix0,
    int32_t ix1,
    int32_t wx,
    __m128i v_iwy,
    __m128i v_wy,
    __m128i v_zero,
    __m128i v_128
) {
    uint32_t u00, u10, u01, u11;
    memcpy(&u00, r0 + (size_t)ix0 * 4, 4);
    memcpy(&u10, r0 + (size_t)ix1 * 4, 4);
    memcpy(&u01, r1 + (size_t)ix0 * 4, 4);
    memcpy(&u11, r1 + (size_t)ix1 * 4, 4);
    __m128i p00 = _mm_unpacklo_epi8(_mm_cvtsi32_si128((int32_t)u00), v_zero);
    __m128i p10 = _mm_unpacklo_epi8(_mm_cvtsi32_si128((int32_t)u10), v_zero);
    __m128i p01 = _mm_unpacklo_epi8(_mm_cvtsi32_si128((int32_t)u01), v_zero);
    __m128i p11 = _mm_unpacklo_epi8(_mm_cvtsi32_si128((int32_t)u11), v_zero);
    __m128i v_wx = _mm_set1_epi16((int16_t)wx);
    __m128i v_iwx = _mm_set1_epi16((int16_t)(256 - wx));
    __m128i top = _mm_srli_epi16(
        _mm_add_epi16(_mm_add_epi16(_mm_mullo_epi16(p00, v_iwx), _mm_mullo_epi16(p10, v_wx)), v_128),
        8
    );
    __m128i bot = _mm_srli_epi16(
        _mm_add_epi16(_mm_add_epi16(_mm_mullo_epi16(p01, v_iwx), _mm_mullo_epi16(p11, v_wx)), v_128),
        8
    );
    return _mm_srli_epi16(
        _mm_add_epi16(_mm_add_epi16(_mm_mullo_epi16(top, v_iwy), _mm_mullo_epi16(bot, v_wy)), v_128),
        8
    );
}
#endif

static void render_card_interior_span(
    const CapCardPrep *prep,
    CapRowCache *cache,
    int32_t y,
    int32_t x_start,
    int32_t x_end,
    uint8_t *dst_row
) {
    const CapFastCard *card = prep->card;
    const int32_t max_x = (int32_t)card->src_w - 1;
    const int32_t max_y = (int32_t)card->src_h - 1;
    float v = ((float)y + 0.5f - card->target_bounds[1]) * prep->inv_th;
    float sy = clampf(v * prep->crop_h + prep->crop_y0, prep->safe_min_y, prep->safe_max_y);

    float du = prep->inv_tw;
    float dsx = (card->mirror_x != 0.0f) ? (-du * prep->crop_w) : (du * prep->crop_w);
    float u0 = ((float)x_start + 0.5f - card->target_bounds[0]) * prep->inv_tw;
    if (card->mirror_x != 0.0f) u0 = 1.0f - u0;
    float sx = u0 * prep->crop_w + prep->crop_x0;

    if (prep->sample_mode == CAP_SAMPLE_BILINEAR) {
        float fy = clampf(sy - 0.5f, 0.0f, (float)max_y);
        int32_t y0 = (int32_t)fy;
        int32_t y1 = (y0 < max_y) ? (y0 + 1) : max_y;
        int32_t wy = (int32_t)((fy - (float)y0) * 256.0f + 0.5f);
        int32_t iwy = 256 - wy;
        const uint8_t *r0 = row_cache_get(cache, y0);
        const uint8_t *r1 = (y1 == y0 || wy == 0) ? r0 : row_cache_get(cache, y1);

        /* Ultra-fast 1:1 exact pixel-aligned copy */
        if (prep->is_unit_copy && (wy == 0 || wy == 256)) {
            float fx0 = sx - 0.5f;
            float frac_x = fabsf(fx0 - roundf(fx0));
            if (frac_x < 1e-3f &&
                sx >= prep->safe_min_x &&
                sx + (float)(x_end - x_start - 1) <= prep->safe_max_x) {
                int32_t ix0 = clamp_i32((int32_t)lrintf(fx0), 0, max_x);
                if (ix0 + (x_end - x_start) <= (int32_t)card->src_w) {
                    const uint8_t *src_row = (wy == 256) ? r1 : r0;
                    memcpy(
                        dst_row + (size_t)x_start * 4,
                        src_row + (size_t)ix0 * 4,
                        (size_t)(x_end - x_start) * 4
                    );
                    return;
                }
            }
        }

        /* Fixed-point 16.16 horizontal step across the interior span */
        int32_t safe_lo = (int32_t)lrintf((clampf(prep->safe_min_x - 0.5f, 0.0f, (float)max_x)) * 65536.0f);
        int32_t safe_hi = (int32_t)lrintf((clampf(prep->safe_max_x - 0.5f, 0.0f, (float)max_x)) * 65536.0f);
        int64_t fx_fp = (int64_t)llround((double)(sx - 0.5f) * 65536.0);
        int64_t dfx_fp = (int64_t)llround((double)dsx * 65536.0);
        uint8_t *out = dst_row + (size_t)x_start * 4;

#if CAP_X86_64
        const __m128i v_zero = _mm_setzero_si128();
        const __m128i v_128 = _mm_set1_epi16(128);
        const __m128i v_wy = _mm_set1_epi16((int16_t)wy);
        const __m128i v_iwy = _mm_set1_epi16((int16_t)iwy);
        for (int32_t x = x_start; x < x_end; x++, fx_fp += dfx_fp, out += 4) {
            int32_t cfp = (int32_t)fx_fp;
            if (cfp < safe_lo) cfp = safe_lo;
            if (cfp > safe_hi) cfp = safe_hi;
            int32_t ix0 = cfp >> 16;
            int32_t ix1 = (ix0 < max_x) ? (ix0 + 1) : max_x;
            int32_t wx = (cfp >> 8) & 0xFF;
            __m128i px16 = bilerp_rgba_u16_sse2(r0, r1, ix0, ix1, wx, v_iwy, v_wy, v_zero, v_128);
            uint32_t packed = (uint32_t)_mm_cvtsi128_si32(_mm_packus_epi16(px16, v_zero)) | 0xFF000000u;
            memcpy(out, &packed, 4);
        }
#else
        for (int32_t x = x_start; x < x_end; x++, fx_fp += dfx_fp, out += 4) {
            int32_t cfp = (int32_t)fx_fp;
            if (cfp < safe_lo) cfp = safe_lo;
            if (cfp > safe_hi) cfp = safe_hi;
            int32_t ix0 = cfp >> 16;
            int32_t ix1 = (ix0 < max_x) ? (ix0 + 1) : max_x;
            int32_t wx = (cfp >> 8) & 0xFF;
            int32_t iwx = 256 - wx;
            const uint8_t *p00 = r0 + (size_t)ix0 * 4;
            const uint8_t *p10 = r0 + (size_t)ix1 * 4;
            const uint8_t *p01 = r1 + (size_t)ix0 * 4;
            const uint8_t *p11 = r1 + (size_t)ix1 * 4;
            out[0] = (uint8_t)((iwy * (iwx * p00[0] + wx * p10[0]) + wy * (iwx * p01[0] + wx * p11[0]) + 32768) >> 16);
            out[1] = (uint8_t)((iwy * (iwx * p00[1] + wx * p10[1]) + wy * (iwx * p01[1] + wx * p11[1]) + 32768) >> 16);
            out[2] = (uint8_t)((iwy * (iwx * p00[2] + wx * p10[2]) + wy * (iwx * p01[2] + wx * p11[2]) + 32768) >> 16);
            out[3] = 255;
        }
#endif
        return;
    }

    if (prep->sample_mode == CAP_SAMPLE_BOX4) {
        float ty = clampf(sy - prep->box_reach_y, prep->safe_min_y, prep->safe_max_y);
        float by = clampf(sy + prep->box_reach_y, prep->safe_min_y, prep->safe_max_y);

        float fyt = clampf(ty - 0.5f, 0.0f, (float)max_y);
        int32_t yt0 = (int32_t)fyt;
        int32_t yt1 = (yt0 < max_y) ? (yt0 + 1) : max_y;
        int32_t wyt = (int32_t)((fyt - (float)yt0) * 256.0f + 0.5f);
        int32_t iwyt = 256 - wyt;

        float fyb = clampf(by - 0.5f, 0.0f, (float)max_y);
        int32_t yb0 = (int32_t)fyb;
        int32_t yb1 = (yb0 < max_y) ? (yb0 + 1) : max_y;
        int32_t wyb = (int32_t)((fyb - (float)yb0) * 256.0f + 0.5f);
        int32_t iwyb = 256 - wyb;

        const uint8_t *rt0 = row_cache_get(cache, yt0);
        const uint8_t *rt1 = (yt1 == yt0) ? rt0 : row_cache_get(cache, yt1);
        const uint8_t *rb0 = row_cache_get(cache, yb0);
        const uint8_t *rb1 = (yb1 == yb0) ? rb0 : row_cache_get(cache, yb1);

        int32_t safe_lo = (int32_t)lrintf((clampf(prep->safe_min_x - 0.5f, 0.0f, (float)max_x)) * 65536.0f);
        int32_t safe_hi = (int32_t)lrintf((clampf(prep->safe_max_x - 0.5f, 0.0f, (float)max_x)) * 65536.0f);
        int64_t reach_fp = (int64_t)llround((double)prep->box_reach_x * 65536.0);
        int64_t fx_fp = (int64_t)llround((double)(sx - 0.5f) * 65536.0);
        int64_t dfx_fp = (int64_t)llround((double)dsx * 65536.0);
        uint8_t *out = dst_row + (size_t)x_start * 4;

#if CAP_X86_64
        const __m128i v_zero = _mm_setzero_si128();
        const __m128i v_128 = _mm_set1_epi16(128);
        const __m128i v_two = _mm_set1_epi16(2);
        const __m128i v_wyt = _mm_set1_epi16((int16_t)wyt);
        const __m128i v_iwyt = _mm_set1_epi16((int16_t)iwyt);
        const __m128i v_wyb = _mm_set1_epi16((int16_t)wyb);
        const __m128i v_iwyb = _mm_set1_epi16((int16_t)iwyb);
        for (int32_t x = x_start; x < x_end; x++, fx_fp += dfx_fp, out += 4) {
            int32_t cfp = (int32_t)fx_fp;
            if (cfp < safe_lo) cfp = safe_lo;
            if (cfp > safe_hi) cfp = safe_hi;

            int32_t lfp = cfp - (int32_t)reach_fp;
            if (lfp < safe_lo) lfp = safe_lo;
            if (lfp > safe_hi) lfp = safe_hi;
            int32_t rfp = cfp + (int32_t)reach_fp;
            if (rfp < safe_lo) rfp = safe_lo;
            if (rfp > safe_hi) rfp = safe_hi;

            int32_t lx0 = lfp >> 16;
            int32_t lx1 = (lx0 < max_x) ? (lx0 + 1) : max_x;
            int32_t lwx = (lfp >> 8) & 0xFF;

            int32_t rx0 = rfp >> 16;
            int32_t rx1 = (rx0 < max_x) ? (rx0 + 1) : max_x;
            int32_t rwx = (rfp >> 8) & 0xFF;

            __m128i s0 = bilerp_rgba_u16_sse2(rt0, rt1, lx0, lx1, lwx, v_iwyt, v_wyt, v_zero, v_128);
            __m128i s1 = bilerp_rgba_u16_sse2(rb0, rb1, lx0, lx1, lwx, v_iwyb, v_wyb, v_zero, v_128);
            __m128i s2 = bilerp_rgba_u16_sse2(rt0, rt1, rx0, rx1, rwx, v_iwyt, v_wyt, v_zero, v_128);
            __m128i s3 = bilerp_rgba_u16_sse2(rb0, rb1, rx0, rx1, rwx, v_iwyb, v_wyb, v_zero, v_128);
            __m128i avg = _mm_srli_epi16(
                _mm_add_epi16(_mm_add_epi16(_mm_add_epi16(s0, s1), _mm_add_epi16(s2, s3)), v_two),
                2
            );
            uint32_t packed = (uint32_t)_mm_cvtsi128_si32(_mm_packus_epi16(avg, v_zero)) | 0xFF000000u;
            memcpy(out, &packed, 4);
        }
#else
        for (int32_t x = x_start; x < x_end; x++, fx_fp += dfx_fp, out += 4) {
            int32_t cfp = (int32_t)fx_fp;
            if (cfp < safe_lo) cfp = safe_lo;
            if (cfp > safe_hi) cfp = safe_hi;

            int32_t lfp = cfp - (int32_t)reach_fp;
            if (lfp < safe_lo) lfp = safe_lo;
            if (lfp > safe_hi) lfp = safe_hi;
            int32_t rfp = cfp + (int32_t)reach_fp;
            if (rfp < safe_lo) rfp = safe_lo;
            if (rfp > safe_hi) rfp = safe_hi;

            int32_t lx0 = lfp >> 16;
            int32_t lx1 = (lx0 < max_x) ? (lx0 + 1) : max_x;
            int32_t lwx = (lfp >> 8) & 0xFF;
            int32_t ilwx = 256 - lwx;

            int32_t rx0 = rfp >> 16;
            int32_t rx1 = (rx0 < max_x) ? (rx0 + 1) : max_x;
            int32_t rwx = (rfp >> 8) & 0xFF;
            int32_t irwx = 256 - rwx;

            const uint8_t *lt00 = rt0 + (size_t)lx0 * 4, *lt10 = rt0 + (size_t)lx1 * 4;
            const uint8_t *lt01 = rt1 + (size_t)lx0 * 4, *lt11 = rt1 + (size_t)lx1 * 4;
            const uint8_t *lb00 = rb0 + (size_t)lx0 * 4, *lb10 = rb0 + (size_t)lx1 * 4;
            const uint8_t *lb01 = rb1 + (size_t)lx0 * 4, *lb11 = rb1 + (size_t)lx1 * 4;

            const uint8_t *rt00 = rt0 + (size_t)rx0 * 4, *rt10 = rt0 + (size_t)rx1 * 4;
            const uint8_t *rt01 = rt1 + (size_t)rx0 * 4, *rt11 = rt1 + (size_t)rx1 * 4;
            const uint8_t *rb00 = rb0 + (size_t)rx0 * 4, *rb10 = rb0 + (size_t)rx1 * 4;
            const uint8_t *rb01 = rb1 + (size_t)rx0 * 4, *rb11 = rb1 + (size_t)rx1 * 4;

            for (int c = 0; c < 3; c++) {
                int32_t s0 = (iwyt * (ilwx * lt00[c] + lwx * lt10[c]) + wyt * (ilwx * lt01[c] + lwx * lt11[c]) + 32768) >> 16;
                int32_t s1 = (iwyb * (ilwx * lb00[c] + lwx * lb10[c]) + wyb * (ilwx * lb01[c] + lwx * lb11[c]) + 32768) >> 16;
                int32_t s2 = (iwyt * (irwx * rt00[c] + rwx * rt10[c]) + wyt * (irwx * rt01[c] + rwx * rt11[c]) + 32768) >> 16;
                int32_t s3 = (iwyb * (irwx * rb00[c] + rwx * rb10[c]) + wyb * (irwx * rb01[c] + rwx * rb11[c]) + 32768) >> 16;
                out[c] = (uint8_t)((s0 + s1 + s2 + s3 + 2) >> 2);
            }
            out[3] = 255;
        }
#endif
        return;
    }

    if (prep->sample_mode == CAP_SAMPLE_UPSCALE) {
        float fy = clampf(sy - 0.5f, 0.0f, (float)max_y);
        int32_t y0 = (int32_t)fy;
        int32_t y1 = (y0 < max_y) ? (y0 + 1) : max_y;
        int32_t wy = (int32_t)((fy - (float)y0) * 256.0f + 0.5f);
        int32_t iwy = 256 - wy;

        float sy_up = clampf(sy - 1.0f, prep->safe_min_y, prep->safe_max_y);
        float fyu = clampf(sy_up - 0.5f, 0.0f, (float)max_y);
        int32_t yu0 = (int32_t)fyu, yu1 = (yu0 < max_y) ? (yu0 + 1) : max_y;
        int32_t wyu = (int32_t)((fyu - (float)yu0) * 256.0f + 0.5f), iwyu = 256 - wyu;

        float sy_dn = clampf(sy + 1.0f, prep->safe_min_y, prep->safe_max_y);
        float fyd = clampf(sy_dn - 0.5f, 0.0f, (float)max_y);
        int32_t yd0 = (int32_t)fyd, yd1 = (yd0 < max_y) ? (yd0 + 1) : max_y;
        int32_t wyd = (int32_t)((fyd - (float)yd0) * 256.0f + 0.5f), iwyd = 256 - wyd;

        const uint8_t *r0 = row_cache_get(cache, y0);
        const uint8_t *r1 = (y1 == y0) ? r0 : row_cache_get(cache, y1);
        const uint8_t *ru0 = row_cache_get(cache, yu0);
        const uint8_t *ru1 = (yu1 == yu0) ? ru0 : row_cache_get(cache, yu1);
        const uint8_t *rd0 = row_cache_get(cache, yd0);
        const uint8_t *rd1 = (yd1 == yd0) ? rd0 : row_cache_get(cache, yd1);

        float sh = prep->upscale_sharpness;
        uint8_t *out = dst_row + (size_t)x_start * 4;
        for (int32_t x = x_start; x < x_end; x++, sx += dsx, out += 4) {
            float csx = clampf(sx, prep->safe_min_x, prep->safe_max_x);
            int32_t cc[3], cl[3], cr[3], ct[3], cb[3];
            sample_row_pair_fixed_x(r0, r1, iwy, wy, max_x, csx, cc);
            sample_row_pair_fixed_x(r0, r1, iwy, wy, max_x, clampf(csx - 1.0f, prep->safe_min_x, prep->safe_max_x), cl);
            sample_row_pair_fixed_x(r0, r1, iwy, wy, max_x, clampf(csx + 1.0f, prep->safe_min_x, prep->safe_max_x), cr);
            sample_row_pair_fixed_x(ru0, ru1, iwyu, wyu, max_x, csx, ct);
            sample_row_pair_fixed_x(rd0, rd1, iwyd, wyd, max_x, csx, cb);
            for (int c = 0; c < 3; c++) {
                float blur = (float)(cl[c] + cr[c] + ct[c] + cb[c]) * 0.25f;
                out[c] = clamp_u8_i32((int32_t)lrintf((float)cc[c] + ((float)cc[c] - blur) * sh));
            }
            out[3] = 255;
        }
        return;
    }

    /* CAP_SAMPLE_SHRINK_RING */
    uint8_t *out = dst_row + (size_t)x_start * 4;
    for (int32_t x = x_start; x < x_end; x++, out += 4) {
        float u = ((float)x + 0.5f - card->target_bounds[0]) * prep->inv_tw;
        sample_card_pixel(prep, cache, u, v, out);
        out[3] = 255;
    }
}

/* ---------------- Edge/shadow/border/blended card span ---------------- */

static void composite_card_edge_span(
    const CapCardPrep *prep,
    CapRowCache *cache,
    int32_t y,
    int32_t x_start,
    int32_t x_end,
    uint8_t *dst_row
) {
    const CapFastCard *card = prep->card;
    const float py_abs = (float)y + 0.5f;
    const float py = py_abs - prep->center_y;
    const float v = (py_abs - card->target_bounds[1]) * prep->inv_th;
    const float edge_pad = fmaxf(2.0f, card->border_width + 2.0f);
    const float pad_u = edge_pad * prep->inv_tw;
    const float pad_v = edge_pad * prep->inv_th;
    const int v_in_pad = (v >= -pad_v && v <= 1.0f + pad_v);
    const float sh_hi = prep->shadow_size + prep->shadow_blur;
    const float sh_lo = -prep->shadow_blur;

    uint8_t *out = dst_row + (size_t)x_start * 4;
    for (int32_t x = x_start; x < x_end; x++, out += 4) {
        float px_abs = (float)x + 0.5f;
        float px = px_abs - prep->center_x;
        float r = corner_radius_for(card, px, py);
        float dist = sdf_rounded_rect(px, py, prep->half_w, prep->half_h, r, card->rounding_type);

        float sa = 0.0f;
        if (prep->shadow_opacity > 0.0f) {
            sa = smoothstep_f32(sh_hi, sh_lo, fabsf(dist)) * prep->shadow_opacity;
        }

        float u = (px_abs - card->target_bounds[0]) * prep->inv_tw;
        if (!v_in_pad || u < -pad_u || u > 1.0f + pad_u) {
            if (sa > 0.0001f) {
                float keep = 1.0f - sa;
                out[0] = (uint8_t)((float)out[0] * keep + 0.5f);
                out[1] = (uint8_t)((float)out[1] * keep + 0.5f);
                out[2] = (uint8_t)((float)out[2] * keep + 0.5f);
            }
            continue;
        }

        float shape_cov = rounded_rect_coverage_fast(
            px, py, prep->half_w, prep->half_h, r, card->rounding_type, dist
        );

        if (card->border_enabled > 0.0f) {
            float outer_dist = sdf_rounded_rect(
                px, py,
                prep->half_w + card->border_width,
                prep->half_h + card->border_width,
                r + card->border_width,
                card->rounding_type
            );
            float outer_cov = rounded_rect_coverage_fast(
                px, py,
                prep->half_w + card->border_width,
                prep->half_h + card->border_width,
                r + card->border_width,
                card->rounding_type,
                outer_dist
            );
            float border_cov = clampf(outer_cov - shape_cov, 0.0f, 1.0f);
            if (border_cov > 0.001f) {
                float fa = border_cov * card->border_color[3];
                float dst_keep = (1.0f - fa) * (1.0f - sa);
                float br = card->border_color[0] * 255.0f * fa;
                float bg = card->border_color[1] * 255.0f * fa;
                float bb = card->border_color[2] * 255.0f * fa;
                out[0] = clamp_u8_i32((int32_t)(br + (float)out[0] * dst_keep + 0.5f));
                out[1] = clamp_u8_i32((int32_t)(bg + (float)out[1] * dst_keep + 0.5f));
                out[2] = clamp_u8_i32((int32_t)(bb + (float)out[2] * dst_keep + 0.5f));
                out[3] = 255;
                continue;
            }
        }

        if (shape_cov <= 0.001f) {
            if (sa > 0.0001f) {
                float keep = 1.0f - sa;
                out[0] = (uint8_t)((float)out[0] * keep + 0.5f);
                out[1] = (uint8_t)((float)out[1] * keep + 0.5f);
                out[2] = (uint8_t)((float)out[2] * keep + 0.5f);
            }
            continue;
        }

        uint8_t sample_rgb[3];
        sample_card_pixel(prep, cache, clampf(u, 0.0f, 1.0f), clampf(v, 0.0f, 1.0f), sample_rgb);
        float fa = shape_cov * card->opacity;
        if (fa >= 0.9999f) {
            out[0] = sample_rgb[0];
            out[1] = sample_rgb[1];
            out[2] = sample_rgb[2];
            out[3] = 255;
        } else {
            float dst_keep = (1.0f - fa) * (1.0f - sa);
            out[0] = clamp_u8_i32((int32_t)((float)sample_rgb[0] * fa + (float)out[0] * dst_keep + 0.5f));
            out[1] = clamp_u8_i32((int32_t)((float)sample_rgb[1] * fa + (float)out[1] * dst_keep + 0.5f));
            out[2] = clamp_u8_i32((int32_t)((float)sample_rgb[2] * fa + (float)out[2] * dst_keep + 0.5f));
            out[3] = 255;
        }
    }
}

static void composite_card_row(
    const CapCardPrep *prep,
    CapRowCache *cache,
    int32_t y,
    uint8_t *dst_row
) {
    if (y < prep->bbox_y0 || y >= prep->bbox_y1) return;
    if (prep->has_opaque_interior && y >= prep->inner_y0 && y < prep->inner_y1) {
        if (prep->bbox_x0 < prep->inner_x0) {
            composite_card_edge_span(prep, cache, y, prep->bbox_x0, prep->inner_x0, dst_row);
        }
        render_card_interior_span(prep, cache, y, prep->inner_x0, prep->inner_x1, dst_row);
        if (prep->inner_x1 < prep->bbox_x1) {
            composite_card_edge_span(prep, cache, y, prep->inner_x1, prep->bbox_x1, dst_row);
        }
    } else {
        composite_card_edge_span(prep, cache, y, prep->bbox_x0, prep->bbox_x1, dst_row);
    }
}

/* ---------------- Background span rendering ---------------- */

typedef struct {
    const CapFastBg *bg;
    float dt_dx;
    float dt_dy;
    float t_origin;
    float start_r, start_g, start_b;
    float diff_r, diff_g, diff_b;
    uint32_t solid_u32;
} CapBgPrep;

static void bg_prepare(CapBgPrep *prep, const CapFastBg *bg, uint32_t out_w, uint32_t out_h) {
    prep->bg = bg;
    memcpy(&prep->solid_u32, bg->solid_rgba, 4);
    float angle_rad = (bg->angle_deg + 270.0f) * (3.14159265358979323846f / 180.0f);
    float dx = cosf(angle_rad);
    float dy = sinf(angle_rad);
    float aspect = (float)out_w / (float)out_h;
    float span = fabsf(dx) * aspect + fabsf(dy);
    if (span < 1e-6f) span = 1.0f;
    prep->dt_dx = (dx * aspect / span) / (float)out_w;
    prep->dt_dy = (dy / span) / (float)out_h;
    prep->t_origin = (-0.5f * dx * aspect - 0.5f * dy) / span + 0.5f;
    prep->start_r = bg->start_rgba[0] * 255.0f;
    prep->start_g = bg->start_rgba[1] * 255.0f;
    prep->start_b = bg->start_rgba[2] * 255.0f;
    prep->diff_r = (bg->end_rgba[0] - bg->start_rgba[0]) * 255.0f;
    prep->diff_g = (bg->end_rgba[1] - bg->start_rgba[1]) * 255.0f;
    prep->diff_b = (bg->end_rgba[2] - bg->start_rgba[2]) * 255.0f;
}

static void render_bg_span(
    const CapBgPrep *prep,
    int32_t y,
    int32_t x_start,
    int32_t x_end,
    uint8_t *dst_row
) {
    if (x_start >= x_end) return;
    if (prep->bg->mode == CAP_BG_SOLID) {
        uint32_t val = prep->solid_u32;
        uint32_t *out32 = (uint32_t *)(dst_row + (size_t)x_start * 4);
        int32_t n = x_end - x_start;
        for (int32_t i = 0; i < n; i++) {
            out32[i] = val;
        }
    } else if (prep->bg->mode == CAP_BG_IMAGE) {
        const uint8_t *src = prep->bg->image_rgba + (size_t)y * prep->bg->image_stride + (size_t)x_start * 4;
        memcpy(dst_row + (size_t)x_start * 4, src, (size_t)(x_end - x_start) * 4);
    } else {
        float t = prep->t_origin + ((float)y + 0.5f) * prep->dt_dy + ((float)x_start + 0.5f) * prep->dt_dx;
        float step = prep->dt_dx;
        uint8_t *out = dst_row + (size_t)x_start * 4;
        for (int32_t x = x_start; x < x_end; x++, t += step, out += 4) {
            float ct = clampf(t, 0.0f, 1.0f);
            out[0] = clamp_u8_i32((int32_t)(prep->start_r + prep->diff_r * ct + 0.5f));
            out[1] = clamp_u8_i32((int32_t)(prep->start_g + prep->diff_g * ct + 0.5f));
            out[2] = clamp_u8_i32((int32_t)(prep->start_b + prep->diff_b * ct + 0.5f));
            out[3] = 255;
        }
    }
}

/* ---------------- Cursor blending (premultiplied RGBA + screen_bounds_mask) ---------------- */

typedef struct {
    const CapFastCursor *cursor;
    int bbox_x0, bbox_x1, bbox_y0, bbox_y1;
    float cos_a, sin_a;
    float inv_w, inv_h;
    int blur_active;
} CapCursorPrep;

static inline float interleaved_noise_f32(float px, float py) {
    float v = sinf(px * 12.9898f + py * 78.233f) * 43758.5453f;
    return v - floorf(v);
}

static void cursor_prepare(CapCursorPrep *prep, const CapFastCursor *cursor, uint32_t out_w, uint32_t out_h) {
    prep->cursor = cursor;
    prep->blur_active = 0;
    if (!cursor || !cursor->active || cursor->width == 0 || cursor->height == 0 ||
        cursor->position_size[2] <= 0.0f || cursor->position_size[3] <= 0.0f ||
        cursor->opacity <= 0.0001f) {
        prep->bbox_x0 = prep->bbox_x1 = prep->bbox_y0 = prep->bbox_y1 = 0;
        return;
    }
    float sx = cursor->position_size[0];
    float sy = cursor->position_size[1];
    float sw = cursor->position_size[2];
    float sh = cursor->position_size[3];
    float c = cosf(cursor->rotation_rad);
    float s = sinf(cursor->rotation_rad);
    prep->cos_a = c;
    prep->sin_a = s;
    prep->inv_w = 1.0f / sw;
    prep->inv_h = 1.0f / sh;

    float bu = cursor->blur_uv[0];
    float bv = cursor->blur_uv[1];
    prep->blur_active = (bu * bu + bv * bv) >= (0.005f * 0.005f);
    float u_min = fminf(0.0f, -bu);
    float v_min = fminf(0.0f, -bv);
    float u_max = 1.0f + fmaxf(0.0f, -bu);
    float v_max = 1.0f + fmaxf(0.0f, -bv);

    float min_x = 1e30f, max_x = -1e30f, min_y = 1e30f, max_y = -1e30f;
    const float u_c[4] = {u_min, u_max, u_min, u_max};
    const float v_c[4] = {v_min, v_min, v_max, v_max};
    for (int i = 0; i < 4; i++) {
        float rx = u_c[i] * c + v_c[i] * s;
        float ry = u_c[i] * s - v_c[i] * c;
        float px = sx + rx * sw;
        float py = sy - ry * sh;
        if (px < min_x) min_x = px;
        if (px > max_x) max_x = px;
        if (py < min_y) min_y = py;
        if (py > max_y) max_y = py;
    }
    prep->bbox_x0 = clamp_i32((int32_t)floorf(min_x) - 1, 0, (int32_t)out_w);
    prep->bbox_x1 = clamp_i32((int32_t)ceilf(max_x) + 1, 0, (int32_t)out_w);
    prep->bbox_y0 = clamp_i32((int32_t)floorf(min_y) - 1, 0, (int32_t)out_h);
    prep->bbox_y1 = clamp_i32((int32_t)ceilf(max_y) + 1, 0, (int32_t)out_h);
}

static inline void sample_cursor_rgba(
    const CapFastCursor *cur,
    int32_t max_x,
    int32_t max_y,
    float u,
    float v,
    float out_rgba[4]
) {
    if (u < 0.0f || u > 1.0f || v < 0.0f || v > 1.0f) {
        out_rgba[0] = out_rgba[1] = out_rgba[2] = out_rgba[3] = 0.0f;
        return;
    }
    float fx = clampf(u * (float)cur->width - 0.5f, 0.0f, (float)max_x);
    float fy = clampf(v * (float)cur->height - 0.5f, 0.0f, (float)max_y);
    int32_t ix0 = (int32_t)fx;
    int32_t iy0 = (int32_t)fy;
    int32_t ix1 = (ix0 < max_x) ? (ix0 + 1) : max_x;
    int32_t iy1 = (iy0 < max_y) ? (iy0 + 1) : max_y;
    float wx = fx - (float)ix0;
    float wy = fy - (float)iy0;
    float iwx = 1.0f - wx;
    float iwy = 1.0f - wy;

    const uint8_t *p00 = cur->rgba + ((size_t)iy0 * cur->width + (size_t)ix0) * 4;
    const uint8_t *p10 = cur->rgba + ((size_t)iy0 * cur->width + (size_t)ix1) * 4;
    const uint8_t *p01 = cur->rgba + ((size_t)iy1 * cur->width + (size_t)ix0) * 4;
    const uint8_t *p11 = cur->rgba + ((size_t)iy1 * cur->width + (size_t)ix1) * 4;

    float w00 = iwx * iwy;
    float w10 = wx * iwy;
    float w01 = iwx * wy;
    float w11 = wx * wy;
    out_rgba[0] = p00[0] * w00 + p10[0] * w10 + p01[0] * w01 + p11[0] * w11;
    out_rgba[1] = p00[1] * w00 + p10[1] * w10 + p01[1] * w01 + p11[1] * w11;
    out_rgba[2] = p00[2] * w00 + p10[2] * w10 + p01[2] * w01 + p11[2] * w11;
    out_rgba[3] = p00[3] * w00 + p10[3] * w10 + p01[3] * w01 + p11[3] * w11;
}

static void composite_cursor_row(const CapCursorPrep *prep, int32_t y, uint8_t *dst_row) {
    if (y < prep->bbox_y0 || y >= prep->bbox_y1 || prep->bbox_x0 >= prep->bbox_x1) return;
    const CapFastCursor *cur = prep->cursor;
    const int32_t max_x = (int32_t)cur->width - 1;
    const int32_t max_y = (int32_t)cur->height - 1;
    const float py = (float)y + 0.5f;
    const float dy = (py - cur->position_size[1]) * prep->inv_h;
    const float bx0 = cur->screen_bounds[0];
    const float by0 = cur->screen_bounds[1];
    const float bx1 = cur->screen_bounds[2];
    const float by1 = cur->screen_bounds[3];
    const float inside_y = fminf(py - by0, by1 - py);
    if (inside_y <= -0.5f) return;

    uint8_t *out = dst_row + (size_t)prep->bbox_x0 * 4;
    for (int32_t x = prep->bbox_x0; x < prep->bbox_x1; x++, out += 4) {
        float px = (float)x + 0.5f;
        float inside = fminf(fminf(px - bx0, bx1 - px), inside_y);
        float mask = clampf(inside + 0.5f, 0.0f, 1.0f);
        if (mask <= 0.0f) continue;

        float dx = (px - cur->position_size[0]) * prep->inv_w;
        float u = dx * prep->cos_a - dy * prep->sin_a;
        float v = dx * prep->sin_a + dy * prep->cos_a;

        float rgba[4] = {0.0f, 0.0f, 0.0f, 0.0f};
        if (!prep->blur_active) {
            sample_cursor_rgba(cur, max_x, max_y, u, v, rgba);
        } else if (cur->path_kernel) {
            float phase = interleaved_noise_f32(px + 13.0f, py + 5.0f);
            float tap[4];
            for (int i = 0; i < 20; i++) {
                float t = ((float)i + phase) * (1.0f / 20.0f);
                sample_cursor_rgba(
                    cur, max_x, max_y,
                    u + cur->blur_uv[0] * t,
                    v + cur->blur_uv[1] * t,
                    tap
                );
                rgba[0] += tap[0];
                rgba[1] += tap[1];
                rgba[2] += tap[2];
                rgba[3] += tap[3];
            }
            rgba[0] *= (1.0f / 20.0f);
            rgba[1] *= (1.0f / 20.0f);
            rgba[2] *= (1.0f / 20.0f);
            rgba[3] *= (1.0f / 20.0f);
        } else {
            float tap[4];
            sample_cursor_rgba(cur, max_x, max_y, u, v, tap);
            rgba[0] = tap[0] * 2.0f;
            rgba[1] = tap[1] * 2.0f;
            rgba[2] = tap[2] * 2.0f;
            rgba[3] = tap[3] * 2.0f;
            for (int i = 1; i < 20; i++) {
                float t = (float)i * (1.0f / 20.0f);
                sample_cursor_rgba(
                    cur, max_x, max_y,
                    u + cur->blur_uv[0] * t,
                    v + cur->blur_uv[1] * t,
                    tap
                );
                rgba[0] += tap[0];
                rgba[1] += tap[1];
                rgba[2] += tap[2];
                rgba[3] += tap[3];
            }
            rgba[0] *= (1.0f / 21.0f);
            rgba[1] *= (1.0f / 21.0f);
            rgba[2] *= (1.0f / 21.0f);
            rgba[3] *= (1.0f / 21.0f);
        }

        float scale = mask * cur->opacity;
        float sa = rgba[3] * (scale * (1.0f / 255.0f));
        if (sa <= 0.0001f) continue;
        float keep = 1.0f - sa;
        out[0] = clamp_u8_i32((int32_t)(rgba[0] * scale + (float)out[0] * keep + 0.5f));
        out[1] = clamp_u8_i32((int32_t)(rgba[1] * scale + (float)out[1] * keep + 0.5f));
        out[2] = clamp_u8_i32((int32_t)(rgba[2] * scale + (float)out[2] * keep + 0.5f));
    }
}

/* ---------------- L1-hot 2-row RGBA -> NV12 BT.709 (matches cpu_yuv.rs) ---------------- */

static inline uint8_t bt709_y_scalar(int32_t r, int32_t g, int32_t b) {
    int32_t y = 16 + ((11966 * r + 40254 * g + 4064 * b + 32768) >> 16);
    if (y < 16) y = 16;
    if (y > 235) y = 235;
    return (uint8_t)y;
}

static inline void bt709_uv_scalar(int32_t r, int32_t g, int32_t b, uint8_t *dst_uv) {
    int32_t cb = 128 + ((-6596 * r - 22189 * g + 28785 * b + 32768) >> 16);
    int32_t cr = 128 + ((28785 * r - 26145 * g - 2640 * b + 32768) >> 16);
    if (cb < 16) cb = 16;
    if (cb > 240) cb = 240;
    if (cr < 16) cr = 16;
    if (cr > 240) cr = 240;
    dst_uv[0] = (uint8_t)cb;
    dst_uv[1] = (uint8_t)cr;
}

static void rgba_pair_to_nv12_scalar(
    const uint8_t *row0,
    const uint8_t *row1,
    uint32_t width,
    uint8_t *dst_y0,
    uint8_t *dst_y1,
    uint8_t *dst_uv
) {
    for (uint32_t x = 0; x + 1 < width; x += 2) {
        const uint8_t *a0 = row0 + (size_t)x * 4;
        const uint8_t *a1 = a0 + 4;
        const uint8_t *b0 = row1 + (size_t)x * 4;
        const uint8_t *b1 = b0 + 4;

        dst_y0[x] = bt709_y_scalar(a0[0], a0[1], a0[2]);
        dst_y0[x + 1] = bt709_y_scalar(a1[0], a1[1], a1[2]);
        dst_y1[x] = bt709_y_scalar(b0[0], b0[1], b0[2]);
        dst_y1[x + 1] = bt709_y_scalar(b1[0], b1[1], b1[2]);

        int32_t r = (a0[0] + a1[0] + b0[0] + b1[0] + 2) >> 2;
        int32_t g = (a0[1] + a1[1] + b0[1] + b1[1] + 2) >> 2;
        int32_t b = (a0[2] + a1[2] + b0[2] + b1[2] + 2) >> 2;
        bt709_uv_scalar(r, g, b, dst_uv + x);
    }
}

#if CAP_X86_64
CAP_TARGET_AVX2
static void rgba_pair_to_nv12_avx2(
    const uint8_t *row0,
    const uint8_t *row1,
    uint32_t width,
    uint8_t *dst_y0,
    uint8_t *dst_y1,
    uint8_t *dst_uv
) {
    const __m256i y_r = _mm256_set1_epi32(11966);
    const __m256i y_g = _mm256_set1_epi32(40254);
    const __m256i y_b = _mm256_set1_epi32(4064);
    const __m256i cb_r = _mm256_set1_epi32(-6596);
    const __m256i cb_g = _mm256_set1_epi32(-22189);
    const __m256i cb_b = _mm256_set1_epi32(28785);
    const __m256i cr_r = _mm256_set1_epi32(28785);
    const __m256i cr_g = _mm256_set1_epi32(-26145);
    const __m256i cr_b = _mm256_set1_epi32(-2640);
    const __m256i v_round = _mm256_set1_epi32(1 << 15);
    const __m256i v_two = _mm256_set1_epi32(2);
    const __m256i v_y_bias = _mm256_set1_epi32(16);
    const __m256i v_y_hi = _mm256_set1_epi32(235);
    const __m256i v_c_bias = _mm256_set1_epi32(128);
    const __m256i v_c_lo = _mm256_set1_epi32(16);
    const __m256i v_c_hi = _mm256_set1_epi32(240);
    const __m256i v_mask = _mm256_set1_epi32(0xFF);
    const __m256i v_pair_mask = _mm256_set1_epi64x(0x00000000FFFFFFFFLL);

    uint32_t x = 0;
    for (; x + 8 <= width; x += 8) {
        __m256i p0 = _mm256_loadu_si256((const __m256i *)(row0 + (size_t)x * 4));
        __m256i p1 = _mm256_loadu_si256((const __m256i *)(row1 + (size_t)x * 4));

        __m256i r0 = _mm256_and_si256(p0, v_mask);
        __m256i g0 = _mm256_and_si256(_mm256_srli_epi32(p0, 8), v_mask);
        __m256i b0 = _mm256_and_si256(_mm256_srli_epi32(p0, 16), v_mask);

        __m256i r1 = _mm256_and_si256(p1, v_mask);
        __m256i g1 = _mm256_and_si256(_mm256_srli_epi32(p1, 8), v_mask);
        __m256i b1 = _mm256_and_si256(_mm256_srli_epi32(p1, 16), v_mask);

        __m256i y0 = _mm256_add_epi32(
            _mm256_mullo_epi32(r0, y_r),
            _mm256_add_epi32(_mm256_mullo_epi32(g0, y_g), _mm256_mullo_epi32(b0, y_b))
        );
        y0 = _mm256_add_epi32(_mm256_srai_epi32(_mm256_add_epi32(y0, v_round), 16), v_y_bias);
        y0 = _mm256_min_epi32(_mm256_max_epi32(y0, v_y_bias), v_y_hi);

        __m256i y1 = _mm256_add_epi32(
            _mm256_mullo_epi32(r1, y_r),
            _mm256_add_epi32(_mm256_mullo_epi32(g1, y_g), _mm256_mullo_epi32(b1, y_b))
        );
        y1 = _mm256_add_epi32(_mm256_srai_epi32(_mm256_add_epi32(y1, v_round), 16), v_y_bias);
        y1 = _mm256_min_epi32(_mm256_max_epi32(y1, v_y_bias), v_y_hi);

        /* Pack 8x i32 -> 8x u8 for y0 and y1 */
        __m128i y0_lo = _mm256_castsi256_si128(y0);
        __m128i y0_hi = _mm256_extracti128_si256(y0, 1);
        __m128i y0_16 = _mm_packus_epi32(y0_lo, y0_hi);
        _mm_storel_epi64((__m128i *)(dst_y0 + x), _mm_packus_epi16(y0_16, y0_16));

        __m128i y1_lo = _mm256_castsi256_si128(y1);
        __m128i y1_hi = _mm256_extracti128_si256(y1, 1);
        __m128i y1_16 = _mm_packus_epi32(y1_lo, y1_hi);
        _mm_storel_epi64((__m128i *)(dst_y1 + x), _mm_packus_epi16(y1_16, y1_16));

        /* 2x2 average for R, G, B into 4 even lanes (0, 2, 4, 6) */
        __m256i rs = _mm256_add_epi32(r0, r1);
        __m256i gs = _mm256_add_epi32(g0, g1);
        __m256i bs = _mm256_add_epi32(b0, b1);

        rs = _mm256_and_si256(_mm256_add_epi32(rs, _mm256_srli_epi64(rs, 32)), v_pair_mask);
        gs = _mm256_and_si256(_mm256_add_epi32(gs, _mm256_srli_epi64(gs, 32)), v_pair_mask);
        bs = _mm256_and_si256(_mm256_add_epi32(bs, _mm256_srli_epi64(bs, 32)), v_pair_mask);

        __m256i ra = _mm256_srai_epi32(_mm256_add_epi32(rs, v_two), 2);
        __m256i ga = _mm256_srai_epi32(_mm256_add_epi32(gs, v_two), 2);
        __m256i ba = _mm256_srai_epi32(_mm256_add_epi32(bs, v_two), 2);

        __m256i cb = _mm256_add_epi32(
            _mm256_mullo_epi32(ra, cb_r),
            _mm256_add_epi32(_mm256_mullo_epi32(ga, cb_g), _mm256_mullo_epi32(ba, cb_b))
        );
        cb = _mm256_add_epi32(_mm256_srai_epi32(_mm256_add_epi32(cb, v_round), 16), v_c_bias);
        cb = _mm256_min_epi32(_mm256_max_epi32(cb, v_c_lo), v_c_hi);

        __m256i cr = _mm256_add_epi32(
            _mm256_mullo_epi32(ra, cr_r),
            _mm256_add_epi32(_mm256_mullo_epi32(ga, cr_g), _mm256_mullo_epi32(ba, cr_b))
        );
        cr = _mm256_add_epi32(_mm256_srai_epi32(_mm256_add_epi32(cr, v_round), 16), v_c_bias);
        cr = _mm256_min_epi32(_mm256_max_epi32(cr, v_c_lo), v_c_hi);

        __m256i uv_32 = _mm256_or_si256(
            _mm256_and_si256(cb, v_pair_mask),
            _mm256_slli_epi64(cr, 32)
        );
        __m128i uv_lo = _mm256_castsi256_si128(uv_32);
        __m128i uv_hi = _mm256_extracti128_si256(uv_32, 1);
        __m128i uv_16 = _mm_packus_epi32(uv_lo, uv_hi);
        _mm_storel_epi64((__m128i *)(dst_uv + x), _mm_packus_epi16(uv_16, uv_16));
    }

    if (x < width) {
        rgba_pair_to_nv12_scalar(
            row0 + (size_t)x * 4,
            row1 + (size_t)x * 4,
            width - x,
            dst_y0 + x,
            dst_y1 + x,
            dst_uv + x
        );
    }
}
#endif

#if CAP_AARCH64
static void rgba_pair_to_nv12_neon(
    const uint8_t *row0,
    const uint8_t *row1,
    uint32_t width,
    uint8_t *dst_y0,
    uint8_t *dst_y1,
    uint8_t *dst_uv
) {
    const int32x4_t y_r = vdupq_n_s32(11966);
    const int32x4_t y_g = vdupq_n_s32(40254);
    const int32x4_t y_b = vdupq_n_s32(4064);
    const int32x4_t cb_r = vdupq_n_s32(-6596);
    const int32x4_t cb_g = vdupq_n_s32(-22189);
    const int32x4_t cb_b = vdupq_n_s32(28785);
    const int32x4_t cr_r = vdupq_n_s32(28785);
    const int32x4_t cr_g = vdupq_n_s32(-26145);
    const int32x4_t cr_b = vdupq_n_s32(-2640);
    const int32x4_t v_round = vdupq_n_s32(1 << 15);
    const int32x4_t v_y_lo = vdupq_n_s32(16);
    const int32x4_t v_y_hi = vdupq_n_s32(235);
    const int32x4_t v_c_bias = vdupq_n_s32(128);
    const int32x4_t v_c_lo = vdupq_n_s32(16);
    const int32x4_t v_c_hi = vdupq_n_s32(240);

    uint32_t x = 0;
    for (; x + 8 <= width; x += 8) {
        uint8x8x4_t p0 = vld4_u8(row0 + (size_t)x * 4);
        uint8x8x4_t p1 = vld4_u8(row1 + (size_t)x * 4);

        uint16x8_t r0_16 = vmovl_u8(p0.val[0]);
        uint16x8_t g0_16 = vmovl_u8(p0.val[1]);
        uint16x8_t b0_16 = vmovl_u8(p0.val[2]);
        uint16x8_t r1_16 = vmovl_u8(p1.val[0]);
        uint16x8_t g1_16 = vmovl_u8(p1.val[1]);
        uint16x8_t b1_16 = vmovl_u8(p1.val[2]);

        int32x4_t y0_lo = vmlaq_s32(vmlaq_s32(vmlaq_s32(v_round, vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(r0_16))), y_r), vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(g0_16))), y_g), vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(b0_16))), y_b);
        int32x4_t y0_hi = vmlaq_s32(vmlaq_s32(vmlaq_s32(v_round, vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(r0_16))), y_r), vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(g0_16))), y_g), vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(b0_16))), y_b);
        y0_lo = vminq_s32(vmaxq_s32(vaddq_s32(vshrq_n_s32(y0_lo, 16), v_y_lo), v_y_lo), v_y_hi);
        y0_hi = vminq_s32(vmaxq_s32(vaddq_s32(vshrq_n_s32(y0_hi, 16), v_y_lo), v_y_lo), v_y_hi);
        vst1_u8(dst_y0 + x, vqmovun_s16(vcombine_s16(vqmovn_s32(y0_lo), vqmovn_s32(y0_hi))));

        int32x4_t y1_lo = vmlaq_s32(vmlaq_s32(vmlaq_s32(v_round, vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(r1_16))), y_r), vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(g1_16))), y_g), vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(b1_16))), y_b);
        int32x4_t y1_hi = vmlaq_s32(vmlaq_s32(vmlaq_s32(v_round, vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(r1_16))), y_r), vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(g1_16))), y_g), vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(b1_16))), y_b);
        y1_lo = vminq_s32(vmaxq_s32(vaddq_s32(vshrq_n_s32(y1_lo, 16), v_y_lo), v_y_lo), v_y_hi);
        y1_hi = vminq_s32(vmaxq_s32(vaddq_s32(vshrq_n_s32(y1_hi, 16), v_y_lo), v_y_lo), v_y_hi);
        vst1_u8(dst_y1 + x, vqmovun_s16(vcombine_s16(vqmovn_s32(y1_lo), vqmovn_s32(y1_hi))));

        uint32x4_t rs = vpaddlq_u16(vaddq_u16(r0_16, r1_16));
        uint32x4_t gs = vpaddlq_u16(vaddq_u16(g0_16, g1_16));
        uint32x4_t bs = vpaddlq_u16(vaddq_u16(b0_16, b1_16));
        int32x4_t ra = vreinterpretq_s32_u32(vrshrq_n_u32(rs, 2));
        int32x4_t ga = vreinterpretq_s32_u32(vrshrq_n_u32(gs, 2));
        int32x4_t ba = vreinterpretq_s32_u32(vrshrq_n_u32(bs, 2));

        int32x4_t cb = vmlaq_s32(vmlaq_s32(vmlaq_s32(v_round, ra, cb_r), ga, cb_g), ba, cb_b);
        cb = vminq_s32(vmaxq_s32(vaddq_s32(vshrq_n_s32(cb, 16), v_c_bias), v_c_lo), v_c_hi);
        int32x4_t cr = vmlaq_s32(vmlaq_s32(vmlaq_s32(v_round, ra, cr_r), ga, cr_g), ba, cr_b);
        cr = vminq_s32(vmaxq_s32(vaddq_s32(vshrq_n_s32(cr, 16), v_c_bias), v_c_lo), v_c_hi);

        int32x4x2_t zipped = vzipq_s32(cb, cr);
        uint8x8_t uv8 = vqmovun_s16(vcombine_s16(vqmovn_s32(zipped.val[0]), vqmovn_s32(zipped.val[1])));
        vst1_u8(dst_uv + x, uv8);
    }

    if (x < width) {
        rgba_pair_to_nv12_scalar(
            row0 + (size_t)x * 4,
            row1 + (size_t)x * 4,
            width - x,
            dst_y0 + x,
            dst_y1 + x,
            dst_uv + x
        );
    }
}
#endif

/* ---------------- Public band composite entry points ---------------- */

static void render_single_row(
    const CapBgPrep *bg_prep,
    const CapCardPrep *disp_prep,
    CapRowCache *disp_cache,
    const CapCardPrep *cam_prep,
    CapRowCache *cam_cache,
    const CapCursorPrep *cur_prep,
    uint32_t out_w,
    int32_t y,
    uint8_t *row_buf
) {
    /* Skip background entirely behind opaque display card interior */
    if (disp_prep && disp_prep->has_opaque_interior &&
        y >= disp_prep->inner_y0 && y < disp_prep->inner_y1) {
        if (disp_prep->inner_x0 > 0) {
            render_bg_span(bg_prep, y, 0, disp_prep->inner_x0, row_buf);
        }
        if (disp_prep->inner_x1 < (int32_t)out_w) {
            render_bg_span(bg_prep, y, disp_prep->inner_x1, (int32_t)out_w, row_buf);
        }
    } else {
        render_bg_span(bg_prep, y, 0, (int32_t)out_w, row_buf);
    }

    if (disp_prep) {
        composite_card_row(disp_prep, disp_cache, y, row_buf);
    }
    if (cur_prep && cur_prep->cursor && cur_prep->cursor->active) {
        composite_cursor_row(cur_prep, y, row_buf);
    }
    if (cam_prep) {
        composite_card_row(cam_prep, cam_cache, y, row_buf);
    }
}

void cap_fast_composite_band_nv12(
    const CapFastBg *bg,
    const CapFastCard *display_card,
    const CapFastCard *camera_card,
    const CapFastCursor *cursor,
    uint32_t out_w,
    uint32_t out_h,
    uint32_t y_start,
    uint32_t y_end,
    uint8_t *dst_y,
    uint8_t *dst_uv,
    uint8_t *scratch
) {
    const int use_avx2 = cap_has_avx2();
    CapBgPrep bg_prep;
    bg_prepare(&bg_prep, bg, out_w, out_h);

    size_t row_bytes = (size_t)out_w * 4;
    uint8_t *row0 = scratch;
    uint8_t *row1 = scratch + row_bytes;
    uint8_t *ring_ptr = row1 + row_bytes;

    CapCardPrep disp_prep_s, cam_prep_s;
    CapRowCache disp_cache, cam_cache;
    const CapCardPrep *disp_prep = NULL;
    const CapCardPrep *cam_prep = NULL;

    if (display_card && display_card->format != CAP_SRC_NONE) {
        card_prepare(&disp_prep_s, display_card, out_w, out_h);
        disp_prep = &disp_prep_s;
        row_cache_init(&disp_cache, display_card, ring_ptr, use_avx2);
        if (display_card->format != CAP_SRC_RGBA) {
            ring_ptr += (size_t)CAP_RING_ROWS * (size_t)display_card->src_w * 4;
        }
    }
    if (camera_card && camera_card->format != CAP_SRC_NONE) {
        card_prepare(&cam_prep_s, camera_card, out_w, out_h);
        cam_prep = &cam_prep_s;
        row_cache_init(&cam_cache, camera_card, ring_ptr, use_avx2);
    }

    CapCursorPrep cur_prep;
    cursor_prepare(&cur_prep, cursor, out_w, out_h);

    for (uint32_t y = y_start; y + 1 < y_end; y += 2) {
        render_single_row(
            &bg_prep, disp_prep, &disp_cache, cam_prep, &cam_cache, &cur_prep,
            out_w, (int32_t)y, row0
        );
        render_single_row(
            &bg_prep, disp_prep, &disp_cache, cam_prep, &cam_cache, &cur_prep,
            out_w, (int32_t)(y + 1), row1
        );

        uint8_t *dy0 = dst_y + (size_t)y * out_w;
        uint8_t *dy1 = dy0 + out_w;
        uint8_t *duv = dst_uv + (size_t)(y >> 1) * out_w;
#if CAP_X86_64
        if (use_avx2) {
            rgba_pair_to_nv12_avx2(row0, row1, out_w, dy0, dy1, duv);
        } else
#elif CAP_AARCH64
        rgba_pair_to_nv12_neon(row0, row1, out_w, dy0, dy1, duv);
        if (0)
#endif
        {
            rgba_pair_to_nv12_scalar(row0, row1, out_w, dy0, dy1, duv);
        }
    }
}

void cap_fast_composite_band_rgba(
    const CapFastBg *bg,
    const CapFastCard *display_card,
    const CapFastCard *camera_card,
    const CapFastCursor *cursor,
    uint32_t out_w,
    uint32_t out_h,
    uint32_t y_start,
    uint32_t y_end,
    uint8_t *dst_rgba,
    uint32_t dst_stride,
    uint8_t *scratch
) {
    const int use_avx2 = cap_has_avx2();
    CapBgPrep bg_prep;
    bg_prepare(&bg_prep, bg, out_w, out_h);

    uint8_t *ring_ptr = scratch;
    CapCardPrep disp_prep_s, cam_prep_s;
    CapRowCache disp_cache, cam_cache;
    const CapCardPrep *disp_prep = NULL;
    const CapCardPrep *cam_prep = NULL;

    if (display_card && display_card->format != CAP_SRC_NONE) {
        card_prepare(&disp_prep_s, display_card, out_w, out_h);
        disp_prep = &disp_prep_s;
        row_cache_init(&disp_cache, display_card, ring_ptr, use_avx2);
        if (display_card->format != CAP_SRC_RGBA) {
            ring_ptr += (size_t)CAP_RING_ROWS * (size_t)display_card->src_w * 4;
        }
    }
    if (camera_card && camera_card->format != CAP_SRC_NONE) {
        card_prepare(&cam_prep_s, camera_card, out_w, out_h);
        cam_prep = &cam_prep_s;
        row_cache_init(&cam_cache, camera_card, ring_ptr, use_avx2);
    }

    CapCursorPrep cur_prep;
    cursor_prepare(&cur_prep, cursor, out_w, out_h);

    for (uint32_t y = y_start; y < y_end; y++) {
        render_single_row(
            &bg_prep, disp_prep, &disp_cache, cam_prep, &cam_cache, &cur_prep,
            out_w, (int32_t)y, dst_rgba + (size_t)y * dst_stride
        );
    }
}

/* ---------------- Precomputed static background helpers ---------------- */

static inline float fract_f32(float x) {
    return x - floorf(x);
}

static inline float hash22(float px, float py) {
    float p3x = fract_f32(px * 0.1031f);
    float p3y = fract_f32(py * 0.1031f);
    float p3z = p3x;
    float d = p3x * (p3y + 33.33f) + p3y * (p3z + 33.33f) + p3z * (p3x + 33.33f);
    p3x += d;
    p3y += d;
    p3z += d;
    return fract_f32((p3x + p3y) * p3z);
}

static inline float value_noise(float px, float py) {
    float ix = floorf(px);
    float iy = floorf(py);
    float fx = px - ix;
    float fy = py - iy;
    float ux = fx * fx * (3.0f - 2.0f * fx);
    float uy = fy * fy * (3.0f - 2.0f * fy);
    float a = hash22(ix, iy);
    float b = hash22(ix + 1.0f, iy);
    float c = hash22(ix, iy + 1.0f);
    float d = hash22(ix + 1.0f, iy + 1.0f);
    float ab = a + (b - a) * ux;
    float cd = c + (d - c) * ux;
    return ab + (cd - ab) * uy;
}

static inline float fbm_noise(float px, float py) {
    float value = 0.0f;
    float amp = 0.5f;
    for (int i = 0; i < 4; i++) {
        value += amp * value_noise(px, py);
        px *= 2.0f;
        py *= 2.0f;
        amp *= 0.5f;
    }
    return value;
}

static inline float overlay_ch(float base, float blend) {
    return (base < 0.5f) ? (2.0f * base * blend) : (1.0f - 2.0f * (1.0f - base) * (1.0f - blend));
}

void cap_fast_render_gradient_noise_band(
    const float start_rgba[4],
    const float end_rgba[4],
    float angle_deg,
    float noise_intensity,
    float noise_scale,
    uint32_t out_w,
    uint32_t out_h,
    uint32_t y_start,
    uint32_t y_end,
    uint8_t *dst_rgba
) {
    float angle_rad = (angle_deg + 270.0f) * (3.14159265358979323846f / 180.0f);
    float dx = cosf(angle_rad);
    float dy = sinf(angle_rad);
    float aspect = (float)out_w / (float)out_h;
    float span = fabsf(dx) * aspect + fabsf(dy);
    if (span < 1e-6f) span = 1.0f;
    float inv_w = 1.0f / (float)out_w;
    float inv_h = 1.0f / (float)out_h;
    float freq = (0.3f + ((100.0f - noise_scale) / 100.0f) * 1.2f) * 600.0f;
    float intensity = (noise_intensity / 100.0f) * 0.25f;

    for (uint32_t y = y_start; y < y_end; y++) {
        float v = ((float)y + 0.5f) * inv_h;
        uint8_t *row = dst_rgba + (size_t)y * out_w * 4;
        for (uint32_t x = 0; x < out_w; x++, row += 4) {
            float u = ((float)x + 0.5f) * inv_w;
            float proj = ((u - 0.5f) * aspect * dx + (v - 0.5f) * dy) / span + 0.5f;
            float t = clampf(proj, 0.0f, 1.0f);
            float r = start_rgba[0] + (end_rgba[0] - start_rgba[0]) * t;
            float g = start_rgba[1] + (end_rgba[1] - start_rgba[1]) * t;
            float b = start_rgba[2] + (end_rgba[2] - start_rgba[2]) * t;
            if (noise_intensity > 0.0f) {
                float n = fbm_noise(u * freq, v * freq);
                r = r + (overlay_ch(r, n) - r) * intensity;
                g = g + (overlay_ch(g, n) - g) * intensity;
                b = b + (overlay_ch(b, n) - b) * intensity;
            }
            row[0] = f32_to_u8(r);
            row[1] = f32_to_u8(g);
            row[2] = f32_to_u8(b);
            row[3] = 255;
        }
    }
}

void cap_fast_render_image_bg_band(
    const uint8_t *src_rgba,
    uint32_t src_w,
    uint32_t src_h,
    float x_inset,
    float y_inset,
    uint32_t out_w,
    uint32_t out_h,
    uint32_t y_start,
    uint32_t y_end,
    uint8_t *dst_rgba
) {
    const int32_t max_x = (int32_t)src_w - 1;
    const int32_t max_y = (int32_t)src_h - 1;
    const float x_span = (0.5f - x_inset) * 2.0f;
    const float y_span = (0.5f - y_inset) * 2.0f;
    const float inv_w = 1.0f / (float)out_w;
    const float inv_h = 1.0f / (float)out_h;

    for (uint32_t y = y_start; y < y_end; y++) {
        float v = ((float)y + 0.5f) * inv_h;
        float sy = clampf((y_inset + y_span * v) * (float)src_h - 0.5f, 0.0f, (float)max_y);
        int32_t iy0 = (int32_t)sy;
        int32_t iy1 = (iy0 < max_y) ? (iy0 + 1) : max_y;
        int32_t wy = (int32_t)((sy - (float)iy0) * 256.0f + 0.5f);
        int32_t iwy = 256 - wy;
        const uint8_t *r0 = src_rgba + (size_t)iy0 * src_w * 4;
        const uint8_t *r1 = src_rgba + (size_t)iy1 * src_w * 4;
        uint8_t *out = dst_rgba + (size_t)y * out_w * 4;

        for (uint32_t x = 0; x < out_w; x++, out += 4) {
            float u = ((float)x + 0.5f) * inv_w;
            float sx = clampf((x_inset + x_span * u) * (float)src_w - 0.5f, 0.0f, (float)max_x);
            int32_t ix0 = (int32_t)sx;
            int32_t ix1 = (ix0 < max_x) ? (ix0 + 1) : max_x;
            int32_t wx = (int32_t)((sx - (float)ix0) * 256.0f + 0.5f);
            int32_t iwx = 256 - wx;
            const uint8_t *p00 = r0 + (size_t)ix0 * 4;
            const uint8_t *p10 = r0 + (size_t)ix1 * 4;
            const uint8_t *p01 = r1 + (size_t)ix0 * 4;
            const uint8_t *p11 = r1 + (size_t)ix1 * 4;
            out[0] = (uint8_t)((iwy * (iwx * p00[0] + wx * p10[0]) + wy * (iwx * p01[0] + wx * p11[0]) + 32768) >> 16);
            out[1] = (uint8_t)((iwy * (iwx * p00[1] + wx * p10[1]) + wy * (iwx * p01[1] + wx * p11[1]) + 32768) >> 16);
            out[2] = (uint8_t)((iwy * (iwx * p00[2] + wx * p10[2]) + wy * (iwx * p01[2] + wx * p11[2]) + 32768) >> 16);
            out[3] = 255;
        }
    }
}
