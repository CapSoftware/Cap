import { AudioSample } from "mediabunny";
// Safari can discard the first encoder input. Submit the priming silence
// and a whole block of wanted samples together, even for a short first decode.
export function firstBlock(
	lead: number,
	span: number,
	soundStart: number,
	soundEnd: number,
) {
	let channels: Float32Array[] | undefined;
	let used = 0;
	let captured = 0;
	let presented = 0;
	return (sample: AudioSample) => {
		const { numberOfChannels, numberOfFrames, sampleRate } = sample;
		const offset = Math.round(sample.timestamp * sampleRate);
		const end = Math.round(soundEnd * sampleRate);
		const selected = Math.min(numberOfFrames, end - offset);
		if (selected <= 0) return null;
		const spanSamples = Math.round(span * sampleRate);
		const first = Math.round(soundStart * sampleRate);
		if (soundStart > 30 || span - soundEnd > 30) throw Error("Large sound gap");
		const gap = offset - captured;
		if (captured === 0 && Math.abs(offset - first) <= 1) captured = offset;
		if (Math.abs(offset - captured) > 1) throw new Error("Gap in audio");
		channels ??= Array.from(
			{ length: numberOfChannels },
			() => new Float32Array(1024),
		);
		if (numberOfChannels !== channels.length)
			throw new Error("Sound format changed");
		const chunks: AudioSample[] = [];
		if (gap > 1 && Math.abs(offset - first) <= 1) {
			for (let left = gap; left >= 1024; left -= 1024) {
				const size = 1024 + (presented === 0 ? lead : 0);
				chunks.push(
					new AudioSample({
						data: new Float32Array(size * numberOfChannels),
						format: "f32-planar",
						sampleRate,
						numberOfChannels,
						timestamp: presented / sampleRate,
					}),
				);
				presented += size;
			}
			used = gap % 1024;
		}
		let pos = 0;
		while (pos < selected) {
			const count = Math.min(selected - pos, 1024 - used);
			for (const [planeIndex, plane] of channels.entries()) {
				sample.copyTo(plane.subarray(used, used + count), {
					frameOffset: pos,
					frameCount: count,
					format: "f32-planar",
					planeIndex,
				});
			}
			used += count;
			pos += count;
			captured += count;
			const final = pos === selected && captured >= end - 1;
			if (used < 1024 && !final) continue;
			const prefix = presented ? 0 : lead;
			const silence = final ? Math.max(0, spanSamples - captured) : 0;
			const size =
				!lead && final
					? used + silence
					: (final ? Math.ceil((used + silence) / 1024) * 1024 + 2048 : 1024) +
						prefix;
			const data = new Float32Array(size * numberOfChannels);
			for (const [index, plane] of channels.entries())
				data.set(plane.subarray(0, used), index * size + prefix);
			chunks.push(
				new AudioSample({
					data,
					format: "f32-planar",
					sampleRate,
					numberOfChannels,
					timestamp: presented / sampleRate,
				}),
			);
			presented += size;
			used = 0;
		}
		return chunks.length ? chunks : null;
	};
}
