enable f16;

struct Params {
    size: vec2<u32>,
    source_origin: vec2<i32>,
    source_max: vec2<i32>,
    write_rows: vec2<u32>,
    out_origin: vec2<i32>,
    tiles: vec2<u32>,
    flat_range: f32,
    reach: i32,
    layer: u32,
    _pad: u32,
};

struct Pair {
    lo: vec4<f16>,
    hi: vec4<f16>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> weights: array<mat4x4<f16>>;
@group(0) @binding(2) var<storage, read> bias: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> input: array<Pair>;
@group(0) @binding(4) var<storage, read_write> features: array<Pair>;
@group(0) @binding(5) var<storage, read> readout: array<mat4x4<f16>>;
@group(0) @binding(6) var<storage, read_write> residual: array<vec4<f16>>;
@group(0) @binding(7) var<storage, read_write> flat_tiles: array<u32>;

@group(1) @binding(0) var source: texture_2d<f32>;
@group(1) @binding(1) var upscaled: texture_storage_2d<rgba8unorm, write>;

const TILE = vec2<i32>(16, 8);

var<workgroup> tile_min: array<vec3<f32>, 64>;
var<workgroup> tile_max: array<vec3<f32>, 64>;

fn inside(p: vec2<i32>) -> bool {
    return all(p >= vec2<i32>(0)) && all(p < vec2<i32>(params.size));
}

fn index(p: vec2<i32>) -> u32 {
    return u32(p.y) * params.size.x + u32(p.x);
}

fn tile_flat(tile: vec2<i32>) -> bool {
    if any(tile < vec2<i32>(0)) || any(tile >= vec2<i32>(params.tiles)) {
        return true;
    }
    return flat_tiles[u32(tile.y) * params.tiles.x + u32(tile.x)] != 0u;
}

fn tile_needed(tile: vec2<i32>) -> bool {
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            if !tile_flat(tile + vec2<i32>(dx, dy)) {
                return true;
            }
        }
    }
    return false;
}

fn source_at(p: vec2<i32>) -> vec3<f32> {
    return textureLoad(source, clamp(params.source_origin + p, vec2<i32>(0), params.source_max), 0).rgb;
}

@compute @workgroup_size(8, 8)
fn classify(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let origin = vec2<i32>(group.xy) * TILE - vec2<i32>(params.reach);
    let span = TILE + vec2<i32>(2 * params.reach);
    var lo = vec3<f32>(1.0);
    var hi = vec3<f32>(0.0);
    for (var i = i32(lane); i < span.x * span.y; i += 64) {
        let p = origin + vec2<i32>(i % span.x, i / span.x);
        let c = source_at(clamp(p, vec2<i32>(0), vec2<i32>(params.size) - vec2<i32>(1)));
        lo = min(lo, c);
        hi = max(hi, c);
    }
    tile_min[lane] = lo;
    tile_max[lane] = hi;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if lane < stride {
            tile_min[lane] = min(tile_min[lane], tile_min[lane + stride]);
            tile_max[lane] = max(tile_max[lane], tile_max[lane + stride]);
        }
        workgroupBarrier();
    }
    if lane == 0u && all(group.xy < params.tiles) {
        let range = tile_max[0] - tile_min[0];
        flat_tiles[group.y * params.tiles.x + group.x] =
            select(0u, 1u, max(max(range.x, range.y), range.z) <= params.flat_range);
    }
}

fn rgb(p: vec2<i32>) -> vec4<f16> {
    return select(vec4<f16>(0.0h), vec4<f16>(vec3<f16>(source_at(p)), 0.0h), inside(p));
}

fn feature(p: vec2<i32>) -> Pair {
    let clamped = clamp(p, vec2<i32>(0), vec2<i32>(params.size) - vec2<i32>(1));
    let raw = input[index(clamped)];
    let ok = inside(p);
    let zero = vec4<f16>(0.0h);
    return Pair(select(zero, raw.lo, ok), select(zero, raw.hi, ok));
}

fn readout_of(f0: vec4<f16>, f1: vec4<f16>) -> vec4<f16> {
    let w = params.layer * 4u;
    let zero = vec4<f16>(0.0h);
    return readout[w] * max(f0, zero) + readout[w + 1u] * max(f1, zero)
        + readout[w + 2u] * max(-f0, zero) + readout[w + 3u] * max(-f1, zero);
}

fn store(p: vec2<i32>, f0: vec4<f16>, f1: vec4<f16>, first_layer: bool) {
    if !inside(p) {
        return;
    }
    let i = index(p);
    features[i] = Pair(f0, f1);
    let contribution = readout_of(f0, f1);
    if first_layer {
        residual[i] = vec4<f16>(bias[2]) + contribution;
    } else {
        residual[i] = residual[i] + contribution;
    }
}

@compute @workgroup_size(8, 8)
fn first(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>) {
    if !tile_needed(vec2<i32>(group.xy)) {
        return;
    }
    let pa = vec2<i32>(i32(id.x) * 2, i32(id.y));
    let pb = pa + vec2<i32>(1, 0);
    var a0 = vec4<f16>(bias[0]);
    var a1 = vec4<f16>(bias[1]);
    var b0 = a0;
    var b1 = a1;
    for (var dy = 0u; dy < 3u; dy++) {
        let row_y = pa.y + i32(dy) - 1;
        let row_tap = dy * 3u;
        var va = rgb(vec2<i32>(pa.x - 1, row_y));
        for (var dx = 0u; dx < 3u; dx++) {
            let vb = rgb(vec2<i32>(pa.x + i32(dx), row_y));
            let tap = row_tap + dx;
            let w0 = weights[tap];
            let w1 = weights[9u + tap];
            a0 += w0 * va;
            b0 += w0 * vb;
            a1 += w1 * va;
            b1 += w1 * vb;
            va = vb;
        }
    }
    store(pa, a0, a1, true);
    store(pb, b0, b1, true);
}

struct Quad {
    a0: vec4<f16>,
    a1: vec4<f16>,
    b0: vec4<f16>,
    b1: vec4<f16>,
};

fn conv(pa: vec2<i32>) -> Quad {
    var a0 = vec4<f16>(bias[0]);
    var a1 = vec4<f16>(bias[1]);
    var b0 = a0;
    var b1 = a1;
    let zero = vec4<f16>(0.0h);
    for (var dy = 0u; dy < 3u; dy++) {
        let row_y = pa.y + i32(dy) - 1;
        let row_tap = dy * 3u;
        let fa = feature(vec2<i32>(pa.x - 1, row_y));
        var pa0 = max(fa.lo, zero);
        var pa1 = max(fa.hi, zero);
        var na0 = max(-fa.lo, zero);
        var na1 = max(-fa.hi, zero);
        for (var dx = 0u; dx < 3u; dx++) {
            let fb = feature(vec2<i32>(pa.x + i32(dx), row_y));
            let pb0 = max(fb.lo, zero);
            let pb1 = max(fb.hi, zero);
            let nb0 = max(-fb.lo, zero);
            let nb1 = max(-fb.hi, zero);
            let tap = row_tap + dx;
            var w = weights[tap];
            a0 += w * pa0;
            b0 += w * pb0;
            w = weights[9u + tap];
            a0 += w * pa1;
            b0 += w * pb1;
            w = weights[18u + tap];
            a0 += w * na0;
            b0 += w * nb0;
            w = weights[27u + tap];
            a0 += w * na1;
            b0 += w * nb1;
            w = weights[36u + tap];
            a1 += w * pa0;
            b1 += w * pb0;
            w = weights[45u + tap];
            a1 += w * pa1;
            b1 += w * pb1;
            w = weights[54u + tap];
            a1 += w * na0;
            b1 += w * nb0;
            w = weights[63u + tap];
            a1 += w * na1;
            b1 += w * nb1;
            pa0 = pb0;
            pa1 = pb1;
            na0 = nb0;
            na1 = nb1;
        }
    }
    return Quad(a0, a1, b0, b1);
}

@compute @workgroup_size(8, 8)
fn body(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>) {
    if !tile_needed(vec2<i32>(group.xy)) {
        return;
    }
    let pa = vec2<i32>(i32(id.x) * 2, i32(id.y));
    let q = conv(pa);
    store(pa, q.a0, q.a1, false);
    store(pa + vec2<i32>(1, 0), q.b0, q.b1, false);
}

fn loaded(p: vec2<i32>) -> vec3<f32> {
    return source_at(clamp(p, vec2<i32>(0), vec2<i32>(params.size) - vec2<i32>(1)));
}

fn finish_pixel_from(
    p: vec2<i32>,
    tl: vec3<f32>,
    t: vec3<f32>,
    tr: vec3<f32>,
    l: vec3<f32>,
    c: vec3<f32>,
    r_px: vec3<f32>,
    bl: vec3<f32>,
    b: vec3<f32>,
    br: vec3<f32>,
    res: vec4<f32>,
) {
    if !inside(p) || u32(p.y) < params.write_rows.x || u32(p.y) >= params.write_rows.y {
        return;
    }
    let corners = array<vec3<f32>, 4>(tl, tr, bl, br);
    let sides_x = array<vec3<f32>, 4>(l, r_px, l, r_px);
    let sides_y = array<vec3<f32>, 4>(t, t, b, b);
    let origin = 2 * (params.out_origin + p);
    for (var s = 0u; s < 4u; s++) {
        let base = 0.5625 * c + 0.1875 * (sides_x[s] + sides_y[s]) + 0.0625 * corners[s];
        let lo = min(min(c, sides_x[s]), min(sides_y[s], corners[s]));
        let hi = max(max(c, sides_x[s]), max(sides_y[s], corners[s]));
        let color = clamp(base + vec3<f32>(res[s]), lo, hi);
        textureStore(upscaled, origin + vec2<i32>(i32(s & 1u), i32(s >> 1u)), vec4<f32>(color, 1.0));
    }
}

@compute @workgroup_size(8, 8)
fn last(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>) {
    let tile_y0 = group.y * u32(TILE.y);
    if tile_y0 + u32(TILE.y) <= params.write_rows.x || tile_y0 >= params.write_rows.y {
        return;
    }
    let pa = vec2<i32>(i32(id.x) * 2, i32(id.y));
    let pb = pa + vec2<i32>(1, 0);
    var ra = vec4<f32>(0.0);
    var rb = vec4<f32>(0.0);
    if !tile_flat(vec2<i32>(group.xy)) {
        let q = conv(pa);
        if inside(pa) {
            ra = vec4<f32>(residual[index(pa)] + readout_of(q.a0, q.a1));
        }
        if inside(pb) {
            rb = vec4<f32>(residual[index(pb)] + readout_of(q.b0, q.b1));
        }
    }
    let t0 = loaded(vec2<i32>(pa.x - 1, pa.y - 1));
    let t1 = loaded(vec2<i32>(pa.x, pa.y - 1));
    let t2 = loaded(vec2<i32>(pa.x + 1, pa.y - 1));
    let t3 = loaded(vec2<i32>(pa.x + 2, pa.y - 1));
    let m0 = loaded(vec2<i32>(pa.x - 1, pa.y));
    let m1 = loaded(vec2<i32>(pa.x, pa.y));
    let m2 = loaded(vec2<i32>(pa.x + 1, pa.y));
    let m3 = loaded(vec2<i32>(pa.x + 2, pa.y));
    let b0 = loaded(vec2<i32>(pa.x - 1, pa.y + 1));
    let b1 = loaded(vec2<i32>(pa.x, pa.y + 1));
    let b2 = loaded(vec2<i32>(pa.x + 1, pa.y + 1));
    let b3 = loaded(vec2<i32>(pa.x + 2, pa.y + 1));
    finish_pixel_from(pa, t0, t1, t2, m0, m1, m2, b0, b1, b2, ra);
    finish_pixel_from(pb, t1, t2, t3, m1, m2, m3, b1, b2, b3, rb);
}
