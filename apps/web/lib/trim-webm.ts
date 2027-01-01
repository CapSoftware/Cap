// Firefox tags VP8 as BT.709 even when its encoder converted canvas pixels
// like MediaRecorder. Leave the colour unspecified, as its recorder does.
export async function normalizeVp8Color(file: Blob) {
	const bytes = new Uint8Array(await file.slice(0, 65536).arrayBuffer());
	function vint(offset: number, id = false) {
		const first = bytes[offset];
		if (!first) throw Error("Missing WebM field");
		const width = Math.clz32(first) - 23;
		let value = id ? first : first & (255 >> width);
		for (let i = 1; i < width; i++)
			value = value * 256 + (bytes[offset + i] ?? Number.NaN);
		return { width, value };
	}
	function range(first: number, last: number, path: number[]): Blob | null {
		for (let at = first; at < last; ) {
			const id = vint(at, true);
			const size = vint(at + id.width);
			const start = at + id.width + size.width;
			const end = start + size.value;
			if (!Number.isSafeInteger(end) || end > last)
				throw Error("Invalid WebM header");
			if (id.value === path[0]) {
				if (path.length === 1) {
					if (end > bytes.length || end - at > 128)
						throw Error("Unexpected WebM colour");
					const pad = new Uint8Array(end - at);
					pad.set([0xec, 128 + pad.length - 2]);
					return new Blob([file.slice(0, at), pad, file.slice(end)], {
						type: file.type,
					});
				}
				const fixed = range(start, end, path.slice(1));
				if (fixed) return fixed;
			}
			if (id.value === 0x1f43b675) break;
			at = end;
		}
		return null;
	}
	return (
		range(0, file.size, [0x18538067, 0x1654ae6b, 0xae, 0xe0, 0x55b0]) ?? file
	);
}
