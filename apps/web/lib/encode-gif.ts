type GifPart = {
	index: number;
	data: Uint8Array<ArrayBuffer>[];
	cursor: number;
};
type GifOptions = { delay: number; quality: number; dither: boolean };

function gifWorkerLimit() {
	const {
		userAgentData,
		hardwareConcurrency,
		deviceMemory = 0,
	} = navigator as Navigator & {
		userAgentData?: { mobile: boolean; platform: string };
		deviceMemory?: number;
	};
	// Chrome on Android tablets can report Linux in desktop mode.
	if (userAgentData?.platform === "Linux" && navigator.maxTouchPoints !== 0)
		return 2;

	return userAgentData?.mobile === false &&
		["macOS", "Windows", "Linux"].includes(userAgentData.platform) &&
		hardwareConcurrency >= 8 &&
		deviceMemory >= 8
		? 4
		: 2;
}

// GIF stores each delay in whole hundredths of a second. Rounding the end of
// every frame, not its length, stops the error from adding up over the clip.
function gifFrameDelay(index: number, delay: number) {
	const end = Math.round(((index + 1) * delay) / 10);
	return (end - Math.round((index * delay) / 10)) * 10;
}

export async function encodeGif(
	pixels: CanvasRenderingContext2D,
	count: number,
	options: GifOptions,
	capture: (index: number, signal: AbortSignal) => Promise<void>,
	progress: (value: number) => void,
	signal: AbortSignal,
) {
	signal.throwIfAborted();
	const { width, height } = pixels.canvas;
	const workers: Worker[] = [];
	const idle: Worker[] = [];
	const parts: Blob[] = [];
	let sent = 0;
	let finished = 0;
	const controller = new AbortController();
	let resume: (() => void) | undefined;
	const update = () =>
		progress(Math.round(5 + (45 * (sent + finished)) / count));
	const feed = async () => {
		for (let index = 0; index < count; index++) {
			await capture(index, controller.signal);
			if (!idle.length && !controller.signal.aborted) {
				await new Promise<void>((ready) => {
					resume = ready;
				});
			}
			if (controller.signal.aborted) return;
			const worker = idle.pop();
			if (!worker) throw new Error("No GIF worker");
			const { data } = pixels.getImageData(0, 0, width, height);
			const last = index === count - 1;
			const delay = gifFrameDelay(index, options.delay);
			const frame = { ...options, delay, width, height, index, last, data };
			worker.postMessage(
				{ ...frame, transparent: null, repeat: 0, canTransfer: true },
				[data.buffer],
			);
			sent++;
			update();
		}
	};

	let cancel: (() => void) | undefined;
	try {
		return await new Promise<Blob>((resolve, reject) => {
			cancel = () => reject(signal.reason);
			signal.addEventListener("abort", cancel);
			const fail = () => reject(new Error("GIF encoding failed"));
			const limit = Math.min(count, gifWorkerLimit());
			while (workers.length < limit) {
				const worker = new Worker("/gif.worker.js");
				workers.push(worker);
				idle.push(worker);
				worker.onerror = fail;
				worker.onmessageerror = fail;
				worker.onmessage = (event: MessageEvent<GifPart>) => {
					if (controller.signal.aborted) return;
					try {
						const { index, data, cursor } = event.data;
						// gif.js keeps the padding on the very last page of the file.
						if (index !== count - 1) {
							const tail = data.pop();
							if (!tail) throw new Error("Missing GIF page");
							data.push(tail.subarray(0, cursor));
						}
						parts[index] = new Blob(data);
						finished++;
						update();
						idle.push(worker);
						resume?.();
						if (finished === count)
							resolve(new Blob(parts, { type: "image/gif" }));
					} catch (error) {
						reject(error);
					}
				};
			}
			feed().catch(reject);
		});
	} finally {
		controller.abort();
		resume?.();
		if (cancel) signal.removeEventListener("abort", cancel);
		for (const worker of workers) worker.terminate();
	}
}
