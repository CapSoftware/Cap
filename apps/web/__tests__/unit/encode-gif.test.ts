import { afterEach, expect, it, vi } from "vitest";
import { encodeGif } from "@/lib/encode-gif";

afterEach(() => {
	vi.unstubAllGlobals();
});

it("keeps frame order and only the last page's padding when workers finish out of order", async () => {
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
			if (index === 0) finishFirst = reply;
			else
				queueMicrotask(() => {
					reply();
					if (index === 2) finishFirst?.();
				});
		}
	}
	vi.stubGlobal("Worker", PageWorker);
	const pixels = {
		canvas: { width: 1, height: 1 },
		getImageData: () => ({ data: new Uint8ClampedArray(4) }),
	} as unknown as CanvasRenderingContext2D;
	const pending = encodeGif(
		pixels,
		3,
		{ delay: 50, quality: 10, dither: false },
		async () => {},
		vi.fn(),
		new AbortController().signal,
	);

	const result = await pending;
	expect(result.type).toBe("image/gif");
	expect(Array.from(new Uint8Array(await result.arrayBuffer()))).toEqual([
		10, 0, 11, 1, 12, 2, 99,
	]);
	expect(terminate).toHaveBeenCalledTimes(2);
});
