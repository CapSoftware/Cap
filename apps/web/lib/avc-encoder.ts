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

type ExportJob = {
	cancelled: boolean;
	pending: Set<() => void>;
};

const samples = new WeakMap<
	VideoEncoderEncodeOptions,
	{
		job: ExportJob;
		space: VideoColorSpaceInit;
	}
>();

async function sourceColor(track: InputVideoTrack, job: ExportJob) {
	const space = await track.getColorSpace();
	const { primaries, matrix, transfer } = space;
	if (
		(primaries as string) === "bt2020" ||
		(matrix as string) === "bt2020-ncl" ||
		(transfer as string) === "pq" ||
		(transfer as string) === "hlg"
	) {
		throw new Error(
			"This browser can't convert this video's colours. Try Chrome or Edge on a computer.",
		);
	}
	// The sample is cloned before encoding, but its options survive. Keep each track's declaration separate.
	return (sample: VideoSample) => {
		samples.set(sample.encodeOptions, { space, job });
		return sample;
	};
}

async function prepare() {
	const result = await probe(false);
	if (result === "ok") return false;
	if (result !== "stalled" || (await probe(true)) !== "ok") return;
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
				if (this.encoder.state === "closed") return;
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
			const { job, space } = samples.get(sample.encodeOptions) ?? {};
			let abort: (() => void) | undefined;
			try {
				if (job?.cancelled) return this.close();
				const frame = sample.toVideoFrame();
				const timestamp = frame.timestamp;
				try {
					this.encoder.encode(frame, options);
				} finally {
					frame.close();
				}
				// Mediabunny queues close() behind this call, so abort must also release a pending flush.
				await new Promise<void>((resolve, reject) => {
					abort = () => {
						resolve();
						this.close();
					};
					job?.pending.add(abort);
					this.encoder.flush().then(resolve, reject);
				});
				if (job?.cancelled) return;
				if (this.failure) throw this.failure;
				const packet = this.packet;
				this.packet = undefined;
				if (packet?.chunk.timestamp !== timestamp)
					throw new Error(MISSING_FRAME);
				if (packet.meta?.decoderConfig)
					setAvcColor(packet.meta.decoderConfig, space ?? {});
				this.onPacket(
					EncodedPacket.fromEncodedChunk(packet.chunk),
					packet.meta,
				);
			} catch (error) {
				this.close();
				throw error;
			} finally {
				if (abort) job?.pending.delete(abort);
			}
		}
		flush() {}
		close() {
			if (this.encoder.state !== "closed") this.encoder.close();
			this.packet = undefined;
		}
	}
	registerEncoder(SerialAvcEncoder);
	return true;
}

let check: ReturnType<typeof prepare> | undefined;
async function detectSerialEncoder() {
	check ??= prepare().catch(() => undefined);
	const attempt = check;
	const result = await attempt;
	if (result === undefined && check === attempt) check = undefined;
	return result;
}

export function createAvcOptions() {
	const job: ExportJob = { cancelled: false, pending: new Set() };
	let enabled: ReturnType<typeof detectSerialEncoder> | undefined;
	return {
		async forTrack(track: InputVideoTrack) {
			if (
				typeof VideoEncoder === "undefined" ||
				typeof OffscreenCanvas === "undefined"
			)
				return;
			enabled ??= detectSerialEncoder();
			if (!(await enabled)) return;
			return {
				hardwareAcceleration: "no-preference" as const,
				process: await sourceColor(track, job),
			};
		},
		async close() {
			job.cancelled = true;
			if (!job.pending.size) return;
			for (const cancel of job.pending) cancel();
			// Let Mediabunny drain queued samples before the conversion disposes its input.
			await new Promise<void>((resolve) => setTimeout(resolve, 0));
		},
	};
}
