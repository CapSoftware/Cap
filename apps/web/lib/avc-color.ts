const codes: Record<string, number> = {
	bt709: 1,
	smpte432: 12,
	bt470bg: 5,
	smpte170m: 6,
	"iec61966-2-1": 13,
};

function colorBit(sps: Uint8Array, fullRange: boolean) {
	// Only accept the High Profile syntax Safari writes through gaps_in_frame_num_value_allowed_flag.
	const bits = Array.from(sps, (x) => x.toString(2).padStart(8, "0")).join("");
	if (!/^001001110110010000000000.{8}101011000101001000110/.test(bits)) return;
	if (sps.some((x, i) => i >= 2 && x <= 3 && !sps[i - 1] && !sps[i - 2]))
		return;
	let at = 53;
	const skipUE = () => {
		const one = bits.indexOf("1", at);
		at = one < 0 ? bits.length : one + 1 + (one - at);
	};
	skipUE();
	skipUE();
	if (!bits.startsWith("11", at)) return;
	at += 2;
	if (bits[at++] === "1") {
		for (let i = 0; i < 4; i++) skipUE();
	}
	// VUI, square pixels, no overscan, video signal, range and colour description.
	if (
		!bits.startsWith(fullRange ? "11000000010110111" : "11000000010110101", at)
	)
		return;
	return at + 17;
}

export function setAvcColor(
	config: VideoDecoderConfig,
	source: VideoColorSpaceInit,
) {
	const { primaries, transfer, matrix } = source;
	const fullRange = config.colorSpace?.fullRange;
	config.colorSpace = undefined;
	if (!primaries || !transfer || !matrix || fullRange == null) return;
	const p = codes[primaries],
		t = codes[transfer],
		m = codes[matrix];
	if (!p || !t || !m) return;
	config.colorSpace = { primaries, transfer, matrix, fullRange };

	const raw = config.description;
	if (!(raw instanceof ArrayBuffer) || raw.byteLength < 12) return;
	const data = new DataView(raw);
	const size = data.getUint16(6);
	if (
		data.getUint8(0) !== 1 ||
		data.getUint8(5) !== 0xe1 ||
		size > 64 ||
		size + 11 > raw.byteLength ||
		data.getUint8(8 + size) !== 1 ||
		data.getUint16(9 + size) + 11 + size !== raw.byteLength
	)
		return;
	const sps = new Uint8Array(raw, 8, size);
	const at = colorBit(sps, fullRange);
	if (at === undefined || at + 32 > size * 8) return;
	const index = 8 + Math.floor(at / 8);
	const shift = 8 - (at % 8);
	const word = data.getUint32(index);
	if (((word >>> shift) & 0xffffff) !== 0x020202) return;
	const value = (p << 16) | (t << 8) | m;
	const copy = new DataView(raw.slice(0));
	copy.setUint32(index, (word & ~(0xffffff << shift)) | (value << shift));
	if (((copy.getUint32(index) >>> shift) & 0xffffff) === value)
		config.description = copy.buffer;
}
