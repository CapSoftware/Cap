import type { Brand } from "./brands";

type Glyph = [
	advance: number,
	left: number,
	top: number,
	width: number,
	height: number,
	offset: number,
];

interface Face {
	size: number;
	ascent: number;
	descent: number;
	glyphs: Record<string, Glyph>;
}

interface Atlas {
	fonts: Record<"brand" | "title" | "body", Face>;
	// One icon per brand id (scripts/card-font.py).
	icons: Record<string, { size: number; offset: number }>;
	bitmaps: Uint8Array;
}

type Rgb = [number, number, number];

export const CARD_WIDTH = 1200;
export const CARD_HEIGHT = 630;
const MARGIN = 80;
const TEXT_WIDTH = CARD_WIDTH - MARGIN * 2;
const BACKGROUND: Rgb = [0xf5, 0xf7, 0xfb];
const INK: Rgb = [0x19, 0x23, 0x37];
const MUTED: Rgb = [0x52, 0x60, 0x78];
const accentOf = (brand: Brand): Rgb => [
	Number.parseInt(brand.color.slice(1, 3), 16),
	Number.parseInt(brand.color.slice(3, 5), 16),
	Number.parseInt(brand.color.slice(5, 7), 16),
];

let atlas: Atlas | undefined;

async function inflate(bytes: ArrayBuffer): Promise<Uint8Array> {
	const stream = new Response(bytes).body?.pipeThrough(
		new DecompressionStream("deflate"),
	);
	return new Uint8Array(await new Response(stream).arrayBuffer());
}

async function deflate(bytes: Uint8Array): Promise<Uint8Array> {
	const stream = new Response(bytes).body?.pipeThrough(
		new CompressionStream("deflate"),
	);
	return new Uint8Array(await new Response(stream).arrayBuffer());
}

// Only the loaded value is cached: a pending promise belongs to the request
// that started it and never settles if that request is cancelled.
async function loadAtlas(assets: Fetcher): Promise<Atlas> {
	if (atlas) return atlas;
	const response = await assets.fetch("https://assets/card-font.bin");
	if (!response.ok) throw new Error("card font missing");
	const raw = await inflate(await response.arrayBuffer());
	const length = new DataView(raw.buffer).getUint32(0, true);
	const header = JSON.parse(
		new TextDecoder().decode(raw.subarray(4, 4 + length)),
	);
	atlas = { ...header, bitmaps: raw.subarray(4 + length) };
	return atlas as Atlas;
}

function drawable(face: Face, text: string): boolean {
	for (const char of text)
		if (!/\s/.test(char) && !face.glyphs[`${char.codePointAt(0)}`])
			return false;
	return true;
}

function glyphFor(face: Face, char: string): Glyph | undefined {
	return face.glyphs[`${char.codePointAt(0)}`] ?? face.glyphs[63];
}

function measure(face: Face, text: string): number {
	let width = 0;
	for (const char of text) width += glyphFor(face, char)?.[0] ?? 0;
	return width;
}

function fit(face: Face, text: string, width: number): string {
	if (measure(face, text) <= width) return text;
	let cut = text;
	while (cut && measure(face, `${cut}…`) > width) cut = cut.slice(0, -1);
	return `${cut.trimEnd()}…`;
}

export function wrap(
	face: Face,
	text: string,
	width: number,
	maxLines: number,
): string[] {
	const words = text.split(/\s+/).filter(Boolean);
	const lines: string[] = [];
	let line = "";
	for (let index = 0; index < words.length; index += 1) {
		const word = words[index];
		const next = line ? `${line} ${word}` : word;
		if (measure(face, next) <= width) {
			line = next;
			continue;
		}
		if (line) lines.push(fit(face, line, width));
		line = word;
		if (lines.length === maxLines - 1) {
			lines.push(fit(face, words.slice(index).join(" "), width));
			return lines;
		}
	}
	if (line) lines.push(fit(face, line, width));
	return lines;
}

class Canvas {
	pixels = new Uint8Array(CARD_WIDTH * CARD_HEIGHT * 3);

	constructor(background: Rgb) {
		this.fill(0, 0, CARD_WIDTH, CARD_HEIGHT, background);
	}

	fill(x: number, y: number, width: number, height: number, color: Rgb) {
		const start = (y * CARD_WIDTH + x) * 3;
		for (let col = 0; col < width; col += 1)
			this.pixels.set(color, start + col * 3);
		for (let row = 1; row < height; row += 1)
			this.pixels.copyWithin(
				start + row * CARD_WIDTH * 3,
				start,
				start + width * 3,
			);
	}

	blend(x: number, y: number, color: Rgb, alpha: number) {
		if (alpha <= 0 || x < 0 || y < 0 || x >= CARD_WIDTH || y >= CARD_HEIGHT)
			return;
		const at = (y * CARD_WIDTH + x) * 3;
		for (let channel = 0; channel < 3; channel += 1)
			this.pixels[at + channel] = Math.round(
				this.pixels[at + channel] * (1 - alpha) + color[channel] * alpha,
			);
	}

	text(
		atlas: Atlas,
		face: Face,
		text: string,
		x: number,
		baseline: number,
		color: Rgb,
	) {
		let pen = x;
		for (const char of text) {
			const glyph = glyphFor(face, char);
			if (!glyph) continue;
			const [advance, left, top, width, height, offset] = glyph;
			const originX = Math.round(pen) + left;
			const originY = baseline + top;
			for (let row = 0; row < height; row += 1)
				for (let col = 0; col < width; col += 1)
					this.blend(
						originX + col,
						originY + row,
						color,
						atlas.bitmaps[offset + row * width + col] / 255,
					);
			pen += advance;
		}
	}

	image(atlas: Atlas, brand: string, x: number, y: number) {
		const { size, offset } = atlas.icons[brand] ?? Object.values(atlas.icons)[0];
		for (let row = 0; row < size; row += 1)
			for (let col = 0; col < size; col += 1) {
				const at = offset + (row * size + col) * 4;
				const rgb = atlas.bitmaps.subarray(at, at + 3);
				this.blend(
					x + col,
					y + row,
					[rgb[0], rgb[1], rgb[2]],
					atlas.bitmaps[at + 3] / 255,
				);
			}
	}
}

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
	let c = n;
	for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
	return c >>> 0;
});

function chunk(type: string, data: Uint8Array): Uint8Array {
	const out = new Uint8Array(12 + data.length);
	const view = new DataView(out.buffer);
	view.setUint32(0, data.length);
	out.set(new TextEncoder().encode(type), 4);
	out.set(data, 8);
	let crc = 0xffffffff;
	for (const byte of out.subarray(4, 8 + data.length))
		crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
	view.setUint32(8 + data.length, (crc ^ 0xffffffff) >>> 0);
	return out;
}

async function png(canvas: Canvas): Promise<Uint8Array> {
	const stride = CARD_WIDTH * 3;
	const raw = new Uint8Array((stride + 1) * CARD_HEIGHT);
	for (let row = 0; row < CARD_HEIGHT; row += 1)
		raw.set(
			canvas.pixels.subarray(row * stride, (row + 1) * stride),
			row * (stride + 1) + 1,
		);
	const ihdr = new Uint8Array(13);
	const view = new DataView(ihdr.buffer);
	view.setUint32(0, CARD_WIDTH);
	view.setUint32(4, CARD_HEIGHT);
	ihdr.set([8, 2, 0, 0, 0], 8);
	const parts = [
		new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
		chunk("IHDR", ihdr),
		chunk("IDAT", await deflate(raw)),
		chunk("IEND", new Uint8Array()),
	];
	const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
	let offset = 0;
	for (const part of parts) {
		out.set(part, offset);
		offset += part.length;
	}
	return out;
}

export async function renderCard(
	assets: Fetcher,
	brand: Brand,
	title: string,
	description: string,
): Promise<Uint8Array | undefined> {
	const font = await loadAtlas(assets);
	const { brand: brandFace, title: titleFace, body } = font.fonts;
	if (
		!drawable(brandFace, brand.name) ||
		!drawable(titleFace, title) ||
		!drawable(body, description)
	)
		return;
	const canvas = new Canvas(BACKGROUND);
	canvas.image(font, brand.id, MARGIN, 72);
	canvas.text(font, brandFace, brand.name, MARGIN + 84, 72 + 43, INK);
	const titleLines = wrap(titleFace, title, TEXT_WIDTH, 3);
	const bodyLines = wrap(body, description, TEXT_WIDTH, 2);
	const titleLeading = 80;
	const bodyLeading = 46;
	const block =
		titleLines.length * titleLeading +
		(bodyLines.length ? 24 + bodyLines.length * bodyLeading : 0);
	let baseline = Math.max(250, 190 + Math.round((370 - block) / 2)) + 56;
	for (const line of titleLines) {
		canvas.text(font, titleFace, line, MARGIN, baseline, INK);
		baseline += titleLeading;
	}
	baseline += 24 - titleLeading + bodyLeading;
	for (const line of bodyLines) {
		canvas.text(font, body, line, MARGIN, baseline, MUTED);
		baseline += bodyLeading;
	}
	canvas.fill(0, CARD_HEIGHT - 14, CARD_WIDTH, 14, accentOf(brand));
	return png(canvas);
}
