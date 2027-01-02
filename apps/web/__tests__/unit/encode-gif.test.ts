import { afterEach, expect, it, vi } from "vitest";
import { encodeGif } from "@/lib/encode-gif";

afterEach(() => {
	vi.unstubAllGlobals();
});

async function encodeOutOfOrder(count: number) {
	let finishFirst: (() => void) | undefined;
	const terminate = vi.fn();
	class PageWorker {
		onmessage?: (event: MessageEvent) => void;
		terminate = terminate;
		postMessage({ index }: { index: number }) {
			const reply = () => {
				const data = [
					new Uint8Array([10 + index]),
					new Uint8Array([index, 99]),
				];
				this.onmessage?.(
					new MessageEvent("message", { data: { index, data, cursor: 1 } }),
				);
			};
			if (index === 0 && count > 1) finishFirst = reply;
			else
				queueMicrotask(() => {
					reply();
					if (index === count - 1) finishFirst?.();
				});
		}
	}
	vi.stubGlobal("Worker", PageWorker);
	const pixels = {
		canvas: { width: 1, height: 1 },
		getImageData: () => ({ data: new Uint8ClampedArray(4) }),
	} as unknown as CanvasRenderingContext2D;
	const result = await encodeGif(
		pixels,
		count,
		{ delay: 50, quality: 10, dither: false },
		async () => {},
		vi.fn(),
		new AbortController().signal,
	);

	expect(result.type).toBe("image/gif");
	const expected = Array.from({ length: count }, (_, index) => [
		10 + index,
		index,
	]).flat();
	expect(Array.from(new Uint8Array(await result.arrayBuffer()))).toEqual([
		...expected,
		99,
	]);
	return terminate.mock.calls.length;
}

const mac = { mobile: false, platform: "macOS" };
const linux = { ...mac, platform: "Linux" };

it.each([
	["Mac", mac, 8, 8, 5, 4],
	["Windows PC", { ...mac, platform: "Windows" }, 16, 16, 5, 4],
	["Windows touchscreen", { ...mac, platform: "Windows" }, 8, 8, 5, 4, 5],
	["Linux PC", linux, 8, 8, 5, 4, 0],
	["Linux touchscreen", linux, 8, 8, 5, 2, 1],
	["Android tablet in desktop mode", linux, 8, 8, 5, 2, 5],
	["unknown Linux touch support", linux, 8, 8, 5, 2],
	["phone", { mobile: true, platform: "Android" }, 8, 8, 5, 2],
	["mobile browser in desktop mode", { ...mac, mobile: true }, 8, 8, 5, 2],
	["Android tablet", { mobile: false, platform: "Android" }, 8, 8, 5, 2],
	["iPad", { mobile: false, platform: "iOS" }, 8, 8, 5, 2],
	["Safari", undefined, 8, undefined, 5, 2],
	["Firefox", undefined, 8, 8, 5, 2],
	["four cores", mac, 4, 8, 5, 2],
	["4 GB of memory", mac, 8, 4, 5, 2],
	["unknown memory", mac, 8, undefined, 5, 2],
	["unknown mobile status", { platform: "macOS" }, 8, 8, 5, 2],
	["two frames", mac, 8, 8, 2, 2],
	["one frame", mac, 8, 8, 1, 1],
] as const)(
	"%s uses the expected worker count and preserves frame order",
	async (
		_,
		userAgentData,
		hardwareConcurrency,
		deviceMemory,
		count,
		workers,
		maxTouchPoints?: number,
	) => {
		vi.stubGlobal("navigator", {
			userAgentData,
			hardwareConcurrency,
			deviceMemory,
			maxTouchPoints,
		});
		expect(await encodeOutOfOrder(count)).toBe(workers);
	},
);

async function sentDelays(count: number, delay: number) {
	const delays: number[] = [];
	class DelayWorker {
		onmessage?: (event: MessageEvent) => void;
		terminate() {}
		postMessage(frame: { index: number; delay: number }) {
			delays[frame.index] = frame.delay;
			const data = [new Uint8Array([0])];
			queueMicrotask(() =>
				this.onmessage?.(
					new MessageEvent("message", {
						data: { index: frame.index, data, cursor: 1 },
					}),
				),
			);
		}
	}
	vi.stubGlobal("Worker", DelayWorker);
	const pixels = {
		canvas: { width: 1, height: 1 },
		getImageData: () => ({ data: new Uint8ClampedArray(4) }),
	} as unknown as CanvasRenderingContext2D;
	await encodeGif(
		pixels,
		count,
		{ delay, quality: 10, dither: false },
		async () => {},
		vi.fn(),
		new AbortController().signal,
	);
	return delays;
}

it.each([
	[15, 3],
	[24, 10],
	[29, 7],
	[30, 3],
	[30, 15],
])(
	"plays a %i fps GIF of a %i s clip at its real length",
	async (fps, seconds) => {
		const count = fps * seconds;
		const delays = await sentDelays(count, 1000 / fps);

		expect(delays).toHaveLength(count);
		expect(delays.every((delay) => delay % 10 === 0 && delay >= 30)).toBe(true);
		expect(delays.reduce((total, delay) => total + delay, 0)).toBe(
			seconds * 1000,
		);
		expect(Math.max(...delays) - Math.min(...delays)).toBeLessThanOrEqual(10);
	},
);
