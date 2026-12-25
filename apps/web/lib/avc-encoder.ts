import type { InputVideoTrack, VideoCodec, VideoSample } from "mediabunny";

import { setAvcColor } from "./avc-color";

// Flushing after each frame delivered about half the requested bitrate in Safari.
const SERIAL_RATE_FACTOR = 2;
const MISSING_FRAME =
	"Your browser couldn't encode every frame. No file was saved. Try the latest Chrome or Edge on a computer.";

async function probe(serial: boolean) {
	let count = 0;
	const encoder = new VideoEncoder({
		output: () => {
			count++;
		},
		error: () => {},
	});
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		encoder.configure({
			codec: "avc1.64001f",
			width: 320,
			height: 180,
			bitrate: 450000,
			latencyMode: "quality",
		});
		const canvas = new OffscreenCanvas(320, 180);
		canvas.getContext("2d", { alpha: false })?.fillRect(0, 0, 320, 180);
		// A cold start and a stalled batch look alike until the first picture returns.
		for (const size of [1, 8]) {
			const before = count;
			const timeout = new Promise<false>((resolve) => {
				timer = setTimeout(() => resolve(false), 2000);
			});
			for (let i = 0; i < size; i++) {
				const frame = new VideoFrame(canvas, {
					timestamp: (before + i) * 33333,
					duration: 33333,
				});
				try {
					encoder.encode(frame, { keyFrame: i === 0 });
				} finally {
					frame.close();
				}
				if (serial || i === size - 1) {
					const done = await Promise.race([
						encoder.flush().then(() => true),
						timeout,
					]);
					if (!done && size === 8 && count === before) return "stalled";
					if (!done || count !== before + i + 1) return;
				}
			}
			clearTimeout(timer);
		}
		return "ok";
	} finally {
		clearTimeout(timer);
		if (encoder.state !== "closed") encoder.close();
	}
}

const colors = new WeakMap<VideoEncoderEncodeOptions, VideoColorSpaceInit>();

async function sourceColor(track: InputVideoTrack) {
	const space = await track.getColorSpace();
	const { primaries, matrix, transfer } = space;
	if (
		(primaries as string) === "bt2020" ||
		(matrix as string) === "bt2020-ncl" ||
		(transfer as string) === "pq" ||
		(transfer as string) === "hlg"
	) {
		throw new Error(
			"This browser can't convert HDR video. Try Chrome or Edge on a computer.",
		);
	}
	if (!primaries || !transfer || !matrix) return;
	// The sample is cloned before encoding, but its options survive. Keep each track's declaration separate.
	return (sample: VideoSample) => {
		colors.set(sample.encodeOptions, space);
		return sample;
	};
}

async function prepare() {
	if ((await probe(false)) !== "stalled" || (await probe(true)) !== "ok")
		return;
	const { CustomVideoEncoder, EncodedPacket, registerEncoder } = await import(
		"mediabunny"
	);
	class SerialAvcEncoder extends CustomVideoEncoder {
		static supports(codec: VideoCodec, config: VideoEncoderConfig) {
			return codec === "avc" && config.hardwareAcceleration === "no-preference";
		}

		private packet?: {
			chunk: EncodedVideoChunk;
			meta?: EncodedVideoChunkMetadata;
		};
		private failure?: Error;
		private encoder = new VideoEncoder({
			output: (chunk, meta) => {
				if (this.packet) this.failure = new Error(MISSING_FRAME);
				else this.packet = { chunk, meta };
			},
			error: (error) => {
				this.failure = error;
			},
		});

		init() {
			const { bitrate } = this.config;
			try {
				this.encoder.configure({
					...this.config,
					latencyMode: "quality",
					bitrate: bitrate ? bitrate * SERIAL_RATE_FACTOR : undefined,
				});
			} catch (error) {
				this.close();
				throw error;
			}
		}

		async encode(sample: VideoSample, options: VideoEncoderEncodeOptions) {
			try {
				const frame = sample.toVideoFrame();
				const timestamp = frame.timestamp;
				try {
					this.encoder.encode(frame, options);
				} finally {
					frame.close();
				}
				await this.encoder.flush();
				if (this.failure) throw this.failure;
				const packet = this.packet;
				this.packet = undefined;
				if (packet?.chunk.timestamp !== timestamp)
					throw new Error(MISSING_FRAME);
				if (packet.meta?.decoderConfig)
					setAvcColor(
						packet.meta.decoderConfig,
						colors.get(sample.encodeOptions) ?? {},
					);
				this.onPacket(
					EncodedPacket.fromEncodedChunk(packet.chunk),
					packet.meta,
				);
			} catch (error) {
				this.close();
				throw error;
			}
		}
		flush() {}
		close() {
			if (this.encoder.state !== "closed") this.encoder.close();
			this.packet = undefined;
		}
	}
	registerEncoder(SerialAvcEncoder);
	// Only the two tools that explicitly set this hint opt in to the registered encoder.
	return { hardwareAcceleration: "no-preference" as const };
}
let options: ReturnType<typeof prepare> | undefined;
export async function avcOptions(track: InputVideoTrack) {
	if (
		typeof VideoEncoder === "undefined" ||
		typeof OffscreenCanvas === "undefined"
	)
		return;
	options ??= prepare().catch(() => undefined);
	const hint = await options;
	if (!hint) return;
	return { ...hint, process: await sourceColor(track) };
}
