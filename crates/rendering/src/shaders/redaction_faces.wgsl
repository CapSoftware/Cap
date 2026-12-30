struct Mask {
    origin: vec2<f32>,
    size: vec2<f32>,
    within: vec4<f32>,
    // Of the corners; below zero for an oval.
    radius: f32,
    feather: f32,
    cell: f32,
    // Zero for a blur.
    block: f32,
    cols: u32,
    rows: u32,
    first_cell: u32,
    first_near: u32,
    near_count: u32,
    flags: u32,
    _pad0: u32,
    _pad1: u32,
};

struct Params {
    frame_size: vec2<f32>,
    mask_count: u32,
    cell_count: u32,
};

const HIGHLIGHTED: u32 = 1u;
const TEXT: u32 = 2u;

@group(0) @binding(0) var<storage, read> masks: array<Mask>;
@group(0) @binding(1) var<storage, read> near: array<u32>;
@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var frame: texture_2d<f32>;
@group(0) @binding(4) var<storage, read_write> sums: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> cells: array<vec4<f32>>;

// How far a point is from the edge of a mask, below zero inside it.
fn edge_distance(mask: Mask, p: vec2<f32>) -> f32 {
    let reach = mask.size * 0.5;
    let offset = p - mask.origin - reach;
    if mask.radius < 0.0 {
        let near_edge = length(offset / reach);
        let slope = length(offset / (reach * reach));
        if near_edge < 0.001 {
            return -min(reach.x, reach.y);
        }
        return near_edge * (near_edge - 1.0) / slope;
    }
    let radius = min(mask.radius, min(reach.x, reach.y));
    let corner = abs(offset) - reach + radius;
    return length(max(corner, vec2<f32>(0.0))) + min(max(corner.x, corner.y), 0.0) - radius;
}

fn inside(within: vec4<f32>, p: vec2<f32>) -> bool {
    return all(p >= within.xy) && all(p < within.zw);
}

// Masks that meet share the pixels between them, each to the nearest, and
// leave those of text masks alone.
fn owns(index: u32, p: vec2<f32>) -> bool {
    let mask = masks[index];
    let own = edge_distance(mask, p);
    for (var i = 0u; i < mask.near_count; i++) {
        let other_index = near[mask.first_near + i];
        let other = masks[other_index];
        if !inside(other.within, p) {
            continue;
        }
        let away = edge_distance(other, p);
        if (other.flags & TEXT) != 0u {
            if away < 0.0 {
                return false;
            }
        } else if away < own || (away == own && other_index < index) {
            return false;
        }
    }
    return true;
}

fn first_cell_corner(mask: Mask) -> vec2<f32> {
    return mask.origin + mask.size * 0.5
        - vec2<f32>(f32(mask.cols), f32(mask.rows)) * mask.cell * 0.5;
}

@compute @workgroup_size(64)
fn sum_cells(@builtin(global_invocation_id) id: vec3<u32>) {
    let cell = id.x;
    if cell >= params.cell_count {
        return;
    }
    var index = 0u;
    for (var i = 0u; i < params.mask_count; i++) {
        if (masks[i].flags & TEXT) == 0u && masks[i].first_cell <= cell {
            index = i;
        }
    }
    let mask = masks[index];
    let local = cell - mask.first_cell;
    let start = first_cell_corner(mask)
        + vec2<f32>(f32(local % mask.cols), f32(local / mask.cols)) * mask.cell;
    let count = min(u32(ceil(mask.cell)), 8u);
    let pitch = mask.cell / f32(count);
    var sum = vec4<f32>(0.0);
    for (var y = 0u; y < count; y++) {
        for (var x = 0u; x < count; x++) {
            let p = floor(start + (vec2<f32>(f32(x), f32(y)) + 0.5) * pitch) + 0.5;
            if any(p < vec2<f32>(0.0)) || any(p >= params.frame_size) {
                continue;
            }
            let own = edge_distance(mask, p) < -1.5 && inside(mask.within, p) && owns(index, p);
            let colour = textureLoad(frame, vec2<i32>(p), 0).rgb;
            sum += vec4<f32>(colour, 1.0) * select(0.0001, 1.0, own);
        }
    }
    sums[cell] = sum;
}

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) index: u32,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOut {
    let mask = masks[instance];
    let corner = vec2<f32>(f32((0x2cu >> vertex) & 1u), f32((0x32u >> vertex) & 1u));
    let reach = max(mask.feather, 0.0) + 1.0;
    let low = clamp(mask.origin - reach, mask.within.xy, mask.within.zw);
    let high = clamp(mask.origin + mask.size + reach, mask.within.xy, mask.within.zw);
    let p = mix(low, high, corner) / params.frame_size;
    var out: VertexOut;
    out.position = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    out.index = instance;
    return out;
}

// Smooth weights for the four cells either side of a point.
fn weights(f: f32) -> vec4<f32> {
    let g = 1.0 - f;
    let f2 = f * f;
    let g2 = g * g;
    return vec4<f32>(
        g2 * g,
        4.0 - 6.0 * f2 + 3.0 * f2 * f,
        4.0 - 6.0 * g2 + 3.0 * g2 * g,
        f2 * f,
    ) / 6.0;
}

fn blurred(mask: Mask, p: vec2<f32>) -> vec3<f32> {
    let at = (p - first_cell_corner(mask)) / mask.cell - 0.5;
    let base = floor(at);
    let across = weights(at.x - base.x);
    let down = weights(at.y - base.y);
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let cell = vec2<i32>(base) + vec2<i32>(x, y) - 1;
            if all(cell >= vec2<i32>(0)) && cell.x < i32(mask.cols) && cell.y < i32(mask.rows) {
                sum += across[x] * down[y]
                    * cells[mask.first_cell + u32(cell.y) * mask.cols + u32(cell.x)];
            }
        }
    }
    return sum.rgb / max(sum.a, 0.0000001);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let mask = masks[in.index];
    let p = in.position.xy;
    let away = edge_distance(mask, p);
    var alpha = clamp(1.0 - away, 0.0, 1.0);
    if mask.feather > 0.0 {
        alpha = 1.0 - smoothstep(0.0, mask.feather, away);
    }
    if alpha <= 0.0 || !inside(mask.within, p) || !owns(in.index, p) {
        discard;
    }
    var at = p;
    if mask.block > 0.0 {
        let blocks = ceil(mask.size / mask.block - 0.001);
        let first = mask.origin + (mask.size - blocks * mask.block) * 0.5;
        at = first + (floor((p - first) / mask.block) + 0.5) * mask.block;
    }
    var colour = blurred(mask, at);
    let ring = max(2.0, params.frame_size.y / 540.0);
    if (mask.flags & HIGHLIGHTED) != 0u && away > -ring {
        colour = mix(colour, vec3<f32>(0.2, 0.55, 1.0), 0.85);
    }
    return vec4<f32>(colour, alpha);
}
