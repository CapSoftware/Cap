import type { InputVideoTrack, VideoSample } from "mediabunny";
import type { createAvcOptions } from "./avc-encoder";

const UNSUPPORTED =
	"This browser can't convert this transparent video to MP4. Try Chrome or Edge on a computer.";

async function onBlack(
	sample: VideoSample,
	width: number,
	height: number,
	Sample: typeof VideoSample,
) {
	if (!sample.hasAlpha) return sample;
	const { timestamp, duration, format } = sample;
	if (format === "RGBA" || format === "BGRA") {
		const pixels = new Uint8Array(sample.allocationSize());
		await sample.copyTo(pixels);
		for (let i = 0; i < pixels.length; i += 4) {
			const alpha = pixels[i + 3] ?? 0;
			if (alpha === 255) continue;
			for (let channel = i; channel < i + 3; channel++) {
				pixels[channel] = Math.round(((pixels[channel] ?? 0) * alpha) / 255);
			}
			pixels[i + 3] = 255;
		}
		return new Sample(pixels, {
			format,
			codedWidth: sample.codedWidth,
			codedHeight: sample.codedHeight,
			timestamp,
			duration,
		});
	}
	if (
		format === "I420A" &&
		sample.codedWidth > width &&
		sample.codedHeight === height
	) {
		// Mediabunny 1.49 packs the visible YUV planes but puts alpha after the decoder's padded width.
		const pixels = new Uint8Array(sample.allocationSize());
		const planes = await sample.copyTo(pixels);
		const area = width * height;
		const end = area + 2 * Math.ceil(width / 2) * Math.ceil(height / 2);
		const alpha = planes[3];
		if (!alpha || alpha.offset < end || alpha.offset + area > pixels.length)
			throw new Error(UNSUPPORTED);
		pixels.copyWithin(end, alpha.offset, alpha.offset + area);
		const visible = new Sample(pixels.subarray(0, end + area), {
			format,
			codedWidth: width,
			codedHeight: height,
			colorSpace: sample.colorSpace.toJSON(),
			timestamp,
			duration,
		});
		try {
			return await visible.transform({ alpha: "discard" });
		} finally {
			visible.close();
		}
	}
	if (sample.codedWidth !== width || sample.codedHeight !== height)
		throw new Error(UNSUPPORTED);
	return sample.transform({ alpha: "discard" });
}

export async function webmToAvc(
	track: InputVideoTrack,
	avc: Pick<ReturnType<typeof createAvcOptions>, "forTrack">,
) {
	if ((await track.getCodec()) === "avc") return { codec: "avc" as const };
	// Firefox can leave the H.264 colour matrix unspecified and mislabel full-range samples.
	if (navigator.userAgent.includes("Firefox/"))
		throw new Error(
			"Your browser can't convert this WebM to MP4. Try the latest Chrome or Edge on a computer.",
		);
	const encoder = await avc.forTrack(track);
	const options = { codec: "avc" as const, forceTranscode: true, ...encoder };
	if (!(await track.canBeTransparent())) return options;
	const { VideoSample: Sample } = await import("mediabunny");
	const width = await track.getCodedWidth();
	const height = await track.getCodedHeight();
	return {
		...options,
		process: async (sample: VideoSample) => {
			const picture = await onBlack(sample, width, height, Sample);
			return encoder ? encoder.process(picture) : picture;
		},
	};
}
