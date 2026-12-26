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

it.each([
	["Mac", mac, 8, 8, 5, 4],
	["Windows PC", { ...mac, platform: "Windows" }, 16, 16, 5, 4],
	["Linux PC", { ...mac, platform: "Linux" }, 8, 8, 5, 4],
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
	) => {
		vi.stubGlobal("navigator", {
			userAgentData,
			hardwareConcurrency,
			deviceMemory,
		});
		expect(await encodeOutOfOrder(count)).toBe(workers);
	},
);
