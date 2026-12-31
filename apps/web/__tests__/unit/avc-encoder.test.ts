import type {
	CustomVideoEncoder,
	InputVideoTrack,
	VideoSample,
} from "mediabunny";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const register = vi.hoisted(() => vi.fn());
vi.mock("mediabunny", () => ({
	CustomVideoEncoder: class {},
	registerEncoder: register,
	EncodedPacket: { fromEncodedChunk: (chunk: EncodedVideoChunk) => chunk },
}));

const close = vi.fn();
const encoders: FakeEncoder[] = [];
let stall = true;
class FakeEncoder {
	state = "unconfigured";
	config?: VideoEncoderConfig;
	times: number[] = [];
	constructor(readonly callbacks: VideoEncoderInit) {
		encoders.push(this);
	}
	configure(config: VideoEncoderConfig) {
		this.config = config;
		this.state = "configured";
	}
	encode(frame: VideoFrame) {
		this.times.push(frame.timestamp);
	}
	async flush() {
		if (
			stall &&
			this.config?.latencyMode !== "realtime" &&
			this.times.length === 8
		)
			return new Promise<void>(() => {});
		for (const time of this.times.splice(0)) this.emit(time);
	}
	emit(timestamp: number) {
		this.callbacks.output({ timestamp } as EncodedVideoChunk, {});
	}
	close() {
		this.state = "closed";
	}
}

beforeEach(() => {
	vi.useFakeTimers();
	vi.resetModules();
	vi.stubGlobal("VideoEncoder", FakeEncoder);
	vi.stubGlobal(
		"OffscreenCanvas",
		class {
			getContext() {
				return { fillRect: vi.fn() };
			}
		},
	);
	vi.stubGlobal(
		"VideoFrame",
		class {
			readonly timestamp: number;
			close = close;
			constructor(_: unknown, init: VideoFrameInit) {
				this.timestamp = init.timestamp ?? 0;
			}
		},
	);
	register.mockClear();
	encoders.length = 0;
	close.mockClear();
	stall = true;
});
afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
	vi.useRealTimers();
});

function input(space: object = {}) {
	return {
		getColorSpace: vi.fn(async () => space),
	} as unknown as InputVideoTrack;
}

async function setup() {
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	const probing = avcOptions.forTrack(input());
	await vi.advanceTimersByTimeAsync(2400);
	const options = await probing;
	const [encoder] = register.mock.calls[0] ?? [];
	if (!encoder) throw new Error("Expected the fallback encoder");
	const config = {
		codec: "avc1.64001f",
		width: 640,
		height: 360,
		bitrate: 900000,
		...options,
	};
	const writer = Reflect.construct(encoder, []) as CustomVideoEncoder;
	const onPacket = vi.fn();
	Object.assign(writer, { config, onPacket });
	writer.init();
	const native = encoders.at(-1);
	if (!native) throw new Error("Missing encoder");
	return { avcOptions, options, native, writer, onPacket, encoder, config };
}
function picture(timestamp: number) {
	return {
		encodeOptions: {},
		toVideoFrame: () => ({ timestamp, close }),
	} as unknown as VideoSample;
}

it("leaves a working encoder alone and checks the page once", async () => {
	stall = false;
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	await Promise.all([
		avcOptions.forTrack(input()),
		avcOptions.forTrack(input()),
	]);
	await createAvcOptions().forTrack(input());
	expect(register).not.toHaveBeenCalled();
	expect(encoders).toHaveLength(1);
	expect(encoders[0]?.state).toBe("closed");
	expect(close).toHaveBeenCalledTimes(9);
});
it("gives a cold encoder and its next batch independent time limits", async () => {
	stall = false;
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	const flush = FakeEncoder.prototype.flush;
	vi.spyOn(FakeEncoder.prototype, "flush").mockImplementation(async function (
		this: FakeEncoder,
	) {
		await new Promise((resolve) => setTimeout(resolve, 1500));
		return flush.call(this);
	});
	const probing = avcOptions.forTrack(input());
	await vi.advanceTimersByTimeAsync(3000);
	expect(await probing).toBeUndefined();
	expect(register).not.toHaveBeenCalled();
	expect(encoders).toHaveLength(1);
	expect(encoders[0]?.state).toBe("closed");
	expect(close).toHaveBeenCalledTimes(9);
});

it("does not treat a partial batch as a stall", async () => {
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	const flush = FakeEncoder.prototype.flush;
	vi.spyOn(FakeEncoder.prototype, "flush").mockImplementation(async function (
		this: FakeEncoder,
	) {
		if (this.times.length === 1) return flush.call(this);
		this.emit(this.times[0] ?? 0);
		await new Promise<void>(() => {});
	});
	const probing = avcOptions.forTrack(input());
	await vi.advanceTimersByTimeAsync(4100);
	expect(await probing).toBeUndefined();
	expect(encoders).toHaveLength(1);
	expect(register).not.toHaveBeenCalled();
});

it("flushes one frame at a time at twice the requested rate for opted-in AVC only", async () => {
	const { writer, native, encoder, config, onPacket } = await setup();
	expect(encoder.supports("avc", config)).toBe(true);
	expect(encoder.supports("hevc", config)).toBe(false);
	expect(
		encoder.supports("avc", { ...config, hardwareAcceleration: undefined }),
	).toBe(false);
	expect(native.config).toMatchObject({
		latencyMode: "quality",
		bitrate: 1800000,
	});
	for (const t of [12, 35000, 978000]) {
		await writer.encode(picture(t), { keyFrame: t === 12 });
		expect(native.times).toHaveLength(0);
		expect(onPacket).toHaveBeenCalledWith(
			expect.objectContaining({ timestamp: t }),
			{},
		);
	}
	await writer.flush();
	writer.close();
	expect(onPacket.mock.calls.map(([v]) => v.timestamp)).toEqual([
		12, 35000, 978000,
	]);
	expect(encoders.every((e) => e.state === "closed")).toBe(true);
	expect(close).toHaveBeenCalledTimes(21);
});

it.each([{ out: [] }, { out: [2] }, { out: [1, 1] }])(
	"rejects missing, reordered or duplicate output $out",
	async ({ out }) => {
		const { writer, native } = await setup();
		native.flush = async () => {
			for (const t of out) native.emit(t);
		};
		await expect(writer.encode(picture(1), {})).rejects.toThrow("every frame");
		expect(native.state).toBe("closed");
		expect(close).toHaveBeenCalledTimes(19);
	},
);
it("only opts in when separate flushes actually work", async () => {
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	vi.spyOn(FakeEncoder.prototype, "flush").mockImplementation(
		() => new Promise<void>(() => {}),
	);
	const probe = avcOptions.forTrack(input());
	await vi.advanceTimersByTimeAsync(2400);
	expect(await probe).toBeUndefined();
	expect(register).not.toHaveBeenCalled();
	expect(encoders).toHaveLength(1);
	expect(encoders[0]?.state).toBe("closed");
});
it("does not replace an encoder that rejects the configuration", async () => {
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	vi.spyOn(FakeEncoder.prototype, "configure").mockImplementationOnce(() => {
		throw new Error("disabled");
	});
	expect(await avcOptions.forTrack(input())).toBeUndefined();
	expect(register).not.toHaveBeenCalled();
	expect(encoders[0]?.state).toBe("closed");
});
it("releases the input on encoder failure", async () => {
	const { writer, native } = await setup();
	native.flush = async () => {
		throw new Error("encoding failed");
	};
	await expect(writer.encode(picture(25), {})).rejects.toThrow(
		"encoding failed",
	);
	expect(native.state).toBe("closed");
	expect(close).toHaveBeenCalledTimes(19);
});
it("closes the encoder on cancel and discards a late packet", async () => {
	const { writer, native, onPacket } = await setup();
	await writer.encode(picture(1), {});
	writer.close();
	native.emit(2);
	expect(onPacket).toHaveBeenCalledTimes(1);
	expect(native.state).toBe("closed");
	expect(close).toHaveBeenCalledTimes(19);
});

it.each([
	{ transfer: "hlg" },
	{ transfer: "pq" },
	{ primaries: "bt2020" },
	{ matrix: "bt2020-ncl" },
])("refuses %j before starting a serial export", async (space) => {
	await setup();
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	await expect(avcOptions.forTrack(input(space))).rejects.toThrow(
		"video's colours",
	);
});

it("retries an inconclusive probe once on a later export, sharing it across tracks", async () => {
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	vi.spyOn(FakeEncoder.prototype, "configure").mockImplementationOnce(() => {
		throw new Error("cold");
	});
	const first = createAvcOptions();
	expect(await first.forTrack(input())).toBeUndefined();
	expect(await first.forTrack(input())).toBeUndefined();
	expect(encoders).toHaveLength(1);
	const retry = createAvcOptions();
	const requests = Promise.all([
		retry.forTrack(input()),
		createAvcOptions().forTrack(input()),
	]);
	await vi.advanceTimersByTimeAsync(2400);
	for (const result of await requests)
		expect(result?.hardwareAcceleration).toBe("no-preference");
	expect(register).toHaveBeenCalledTimes(1);
	await createAvcOptions().forTrack(input());
	expect(encoders).toHaveLength(3);
});

it("releases a hung flush without stopping the next conversion", async () => {
	const { avcOptions, writer, native, onPacket, options } = await setup();
	const frame = picture(1);
	options?.process(frame);
	native.flush = () => new Promise<void>(() => {});
	const pending = writer.encode(frame, {});
	expect(native.times).toEqual([1]);
	const closed = avcOptions.close();
	expect(native.state).toBe("closed");
	await pending;
	await vi.advanceTimersByTimeAsync(1);
	await closed;
	native.emit(1);
	expect(onPacket).not.toHaveBeenCalled();
	const retry = await setup();
	const next = picture(2);
	retry.options?.process(next);
	await retry.writer.encode(next, {});
	expect(retry.onPacket).toHaveBeenCalledTimes(1);
	retry.writer.close();
});

it("keeps each track's encoder separate when one export is cancelled", async () => {
	const one = await setup();
	const two = await setup();
	const a = picture(1);
	const b = picture(2);
	one.options?.process(a);
	two.options?.process(b);
	await one.writer.encode(a, {});
	await two.writer.encode(b, {});
	await one.avcOptions.close();
	await one.writer.encode(a, {});
	expect(one.onPacket).toHaveBeenCalledTimes(1);
	expect(one.native.state).toBe("closed");
	expect(two.native.state).toBe("configured");
	two.writer.close();
});

it("rejects an alternate HDR track after an ordinary primary track in the same conversion", async () => {
	const { avcOptions } = await setup();
	const other = input({
		primaries: "bt2020",
		transfer: "bt709",
		matrix: "bt2020-ncl",
	});
	await expect(avcOptions.forTrack(other)).rejects.toThrow("video's colours");
	expect(other.getColorSpace).toHaveBeenCalledOnce();
	expect(register).toHaveBeenCalledOnce();
	await avcOptions.close();
});

it("does not check HDR with the default encoder", async () => {
	stall = false;
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	const track = input({ transfer: "hlg" });
	expect(await avcOptions.forTrack(track)).toBeUndefined();
	expect(track.getColorSpace).not.toHaveBeenCalled();
});

it("only associates complete declarations with their own track", async () => {
	const { writer, native, onPacket } = await setup();
	const { createAvcOptions } = await import("@/lib/avc-encoder");
	const avcOptions = createAvcOptions();
	const space = {
		primaries: "bt709",
		transfer: "bt709",
		matrix: "bt709",
	} as const;
	const tagged = await avcOptions.forTrack(input(space));
	const p3 = await avcOptions.forTrack(
		input({ ...space, primaries: "smpte432" }),
	);
	const partial = await avcOptions.forTrack(input({ matrix: "bt709" }));

	const a = picture(1);
	const b = picture(2);
	const c = picture(3);
	tagged?.process?.(a);
	p3?.process?.(c);
	partial?.process(b);
	native.flush = async () => {
		const config = {
			codec: "avc1.64001f",
			colorSpace: { transfer: "iec61966-2-1", fullRange: true },
		} as const;
		for (const timestamp of native.times.splice(0)) {
			native.callbacks.output({ timestamp } as EncodedVideoChunk, {
				decoderConfig: {
					...config,
					description: Uint8Array.from(
						Buffer.from(
							"0164001effe100152764001eac5230280bfe5c05b8101011856bdef80801000428fe09cb",
							"hex",
						),
					).buffer,
				},
			});
		}
	};
	await writer.encode(a, {});
	await writer.encode(b, {});
	await writer.encode(c, {});
	expect(
		onPacket.mock.calls.map(([, meta]) => meta.decoderConfig.colorSpace),
	).toEqual([
		{ ...space, fullRange: true },
		undefined,
		{ ...space, primaries: "smpte432", fullRange: true },
	]);
	writer.close();
});
