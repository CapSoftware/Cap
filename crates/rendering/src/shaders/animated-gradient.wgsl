struct GradientUniforms {
	stops: array<vec4<f32>, 5>,
	flow: vec4<f32>,
	lighting: vec4<f32>,
	texture: vec4<f32>,
	motion: vec4<f32>,
	output: vec4<f32>,
	// 1 for an ordered dither of the palette, then the cell in output pixels.
	dither: vec4<f32>,
	// (cos(flow.x), sin(flow.x), 1 / projection_span, aspect)
	flow_basis: vec4<f32>,
	// (scale, exp2(exposure), max(grain_size, 0.5), ripple_inv_size)
	surface_extra: vec4<f32>,
	// (seed ^ (time_cell * 0xc2b2ae35u), detail, stop_count, 0)
	grain_hash: vec4<u32>,
	// 0..6 = guide, 6..12 = flowing: (TAU * wave_a.xy, TAU * wave_b.xy)
	wave_ab: array<vec4<f32>, 12>,
	// 0..6 = guide, 6..12 = flowing: (phase_a_t, phase_b_t, amp_a_norm, amp_b_norm)
	phase_amp: array<vec4<f32>, 12>,
}

struct VertexOutput {
	@builtin(position) position: vec4<f32>,
	@location(0) uv: vec2<f32>,
}

struct HarmonicField {
	value: f32,
	gradient: vec2<f32>,
}

@group(0) @binding(0) var<uniform> u: GradientUniforms;
@group(0) @binding(1) var surface: texture_2d<f32>;
@group(0) @binding(2) var surface_sampler: sampler;

const TAU: f32 = 6.283185307179586;
const LIGHT_DIRECTION: vec3<f32> = vec3<f32>(-0.41244664, -0.53274357, 0.73896689);

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
	var positions = array<vec2<f32>, 3>(
		vec2<f32>(-1.0, -1.0),
		vec2<f32>(3.0, -1.0),
		vec2<f32>(-1.0, 3.0),
	);
	let position = positions[vertex_index];
	var output: VertexOutput;
	output.position = vec4<f32>(position, 0.0, 1.0);
	output.uv = vec2<f32>((position.x + 1.0) * 0.5, (1.0 - position.y) * 0.5);
	return output;
}

fn harmonic_field(
	coordinate: vec2<f32>,
	base: u32,
	detail: u32,
) -> HarmonicField {
	var value = 0.0;
	var gradient = vec2<f32>(0.0);
	for (var level = 0u; level < 6u; level = level + 1u) {
		if (level >= detail) {
			break;
		}
		let w = u.wave_ab[base + level];
		let p = u.phase_amp[base + level];
		let theta_a = dot(coordinate, w.xy) + p.x;
		let theta_b = dot(coordinate, w.zw) + p.y;
		value += sin(theta_a) * p.z + cos(theta_b) * p.w;
		gradient += cos(theta_a) * w.xy * p.z - sin(theta_b) * w.zw * p.w;
	}
	return HarmonicField(value, gradient);
}

fn palette(position: f32) -> vec3<f32> {
	let count = u.grain_hash.z;
	let first = u.stops[0];
	if (position <= first.w) {
		return first.rgb;
	}
	var previous = first;
	for (var index = 1u; index < 5u; index = index + 1u) {
		if (index >= count) {
			break;
		}
		let current = u.stops[index];
		if (position <= current.w) {
			let interval = max(current.w - previous.w, 0.00001);
			let progress = clamp((position - previous.w) / interval, 0.0, 1.0);
			return mix(previous.rgb, current.rgb, progress);
		}
		previous = current;
	}
	return previous.rgb;
}

fn edge_aligned_uv(uv: vec2<f32>) -> vec2<f32> {
	let pixel_step = vec2<f32>(abs(dpdx(uv.x)), abs(dpdy(uv.y)));
	let span = max(vec2<f32>(1.0) - pixel_step, vec2<f32>(0.00001));
	return clamp((uv - pixel_step * 0.5) / span, vec2<f32>(0.0), vec2<f32>(1.0));
}

@fragment
fn fs_surface(input: VertexOutput) -> @location(0) vec4<f32> {
	let uv = edge_aligned_uv(input.uv);
	let direction = u.flow_basis.xy;
	let perpendicular = vec2<f32>(-direction.y, direction.x);
	let base_position = dot(uv - vec2<f32>(0.5), direction) * u.flow_basis.z + 0.5;
	let canvas = vec2<f32>((uv.x - 0.5) * u.flow_basis.w, uv.y - 0.5);
	let coordinate = vec2<f32>(dot(canvas, direction), dot(canvas, perpendicular)) * u.surface_extra.x;
	let detail = u.grain_hash.y;
	let guide = harmonic_field(coordinate, 0u, detail);
	let bend = vec2<f32>(
		guide.value * 0.58 - guide.gradient.y * 0.10,
		-guide.value * 0.31 + guide.gradient.x * 0.10,
	);
	let curved_coordinate = coordinate + bend * u.flow.w;
	let flowing = harmonic_field(
		curved_coordinate + vec2<f32>(2.73, -1.91),
		6u,
		detail,
	);
	let displacement = guide.value * 0.57 + flowing.value * 0.43;
	let gradient_position = clamp(base_position + displacement * u.flow.z * 0.60, 0.0, 1.0);
	var color = palette(gradient_position);

	let inv_ripple_size = u.surface_extra.w;
	let ripple_phase = TAU * (
		(flowing.value * 0.56 + guide.value * 0.22) * inv_ripple_size +
		dot(coordinate, vec2<f32>(0.08, -0.05))
	);
	let ripple_enabled = select(0.0, 1.0, u.lighting.w > 0.0);
	let base_slope = flowing.gradient * 0.64 + guide.gradient * 0.36;
	let ripple_slope = cos(ripple_phase) * TAU * inv_ripple_size * (
		flowing.gradient * 0.56 + guide.gradient * 0.22 + vec2<f32>(0.08, -0.05)
	);
	let slope = base_slope + ripple_slope * ripple_enabled * 0.18;
	let relief = u.lighting.x;
	let normal = normalize(vec3<f32>(-slope * relief * 0.42, 1.0));
	let illumination = dot(normal, LIGHT_DIRECTION);
	let illum_pos = max(illumination, 0.0);
	let illum2 = illum_pos * illum_pos;
	let highlight = illum2 * illum2 * u.lighting.y * relief * 0.32;
	let shadow = (1.0 - smoothstep(0.12, 0.82, illumination)) * u.lighting.z * relief * 0.28;
	color = color * (1.0 - shadow) + vec3<f32>(highlight);
	// The palette position rides along in alpha, so the composite can dither
	// it at full resolution.
	return vec4<f32>(color, gradient_position);
}

// The 8x8 Bayer threshold for a cell, in (0, 1).
fn bayer8(cell: vec2<u32>) -> f32 {
	let x = cell.x & 7u;
	let xy = (cell.x ^ cell.y) & 7u;
	let index = ((xy & 1u) << 5u) | ((x & 1u) << 4u) | ((xy & 2u) << 2u)
		| ((x & 2u) << 1u) | ((xy & 4u) >> 1u) | ((x & 4u) >> 2u);
	return (f32(index) + 0.5) / 64.0;
}

// The palette at `position`, as a dither: between two stops, each cell takes
// one stop or the other, more of the nearer one, so only the palette's own
// colours are ever drawn.
fn dithered_palette(position: f32, threshold: f32) -> vec3<f32> {
	let first = u.stops[0];
	if (position <= first.w) {
		return first.rgb;
	}
	let count = u.grain_hash.z;
	var previous = first;
	var current = u.stops[1];
	if (position > current.w && count > 2u) {
		previous = current;
		current = u.stops[2];
		if (position > current.w && count > 3u) {
			previous = current;
			current = u.stops[3];
			if (position > current.w && count > 4u) {
				previous = current;
				current = u.stops[4];
			}
		}
	}
	if (position > current.w) {
		return current.rgb;
	}
	let interval = max(current.w - previous.w, 0.00001);
	let progress = clamp((position - previous.w) / interval, 0.0, 1.0);
	return select(previous.rgb, current.rgb, progress > threshold);
}

fn hash_u32(input: u32) -> u32 {
	var value = input;
	value = (value ^ (value >> 16u)) * 0x7feb352du;
	value = (value ^ (value >> 15u)) * 0x846ca68bu;
	return value ^ (value >> 16u);
}

fn grain_value(uv: vec2<f32>) -> f32 {
	let pixel = vec2<u32>(floor(uv * max(u.output.xy, vec2<f32>(1.0)) / u.surface_extra.z));
	let hash = hash_u32(
		pixel.x * 0x9e3779b9u ^ pixel.y * 0x85ebca6bu ^ u.grain_hash.x,
	);
	return f32(hash & 0x00ffffffu) / 16777215.0;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
	let surface_sample = textureSample(surface, surface_sampler, input.uv);
	var color = surface_sample.rgb;
	let dither = u.dither.x > 0.5;
	if (dither) {
		let cell = vec2<u32>(floor(input.position.xy / max(u.dither.y, 1.0)));
		color = dithered_palette(surface_sample.a, bayer8(cell));
	}
	color *= u.surface_extra.y;
	color = (color - vec3<f32>(0.5)) * u.texture.w + vec3<f32>(0.5);
	let luminance = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
	let neutral = vec3<f32>(luminance);
	if (u.motion.y <= 1.0) {
		color = mix(neutral, color, u.motion.y);
	} else {
		let saturation = max(color.r, max(color.g, color.b)) - min(color.r, min(color.g, color.b));
		let vibrance = 1.0 + (u.motion.y - 1.0) * (1.0 - clamp(saturation, 0.0, 1.0));
		color = neutral + (color - neutral) * vibrance;
	}
	// A dither is its own texture: grain would only blur its cells.
	if (!dither && u.texture.x > 0.0) {
		let grain = (grain_value(input.uv) - 0.5) * u.texture.x * 0.18;
		color += vec3<f32>(grain);
	}
	return vec4<f32>(clamp(color, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
