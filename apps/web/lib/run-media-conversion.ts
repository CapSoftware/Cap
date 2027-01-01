import type { Conversion, Output } from "mediabunny";
import type { MediaConversionOptions } from "./media-converters";

export async function runMediaConversion(
	conversion: Conversion,
	output: Output,
	{
		signal,
		onProgress,
		watchIdle = true,
	}: MediaConversionOptions & { watchIdle?: boolean },
	timeoutMessage: string,
) {
	let timer: ReturnType<typeof setInterval> | undefined;
	let rejectStop: (reason: unknown) => void;
	const stopped = new Promise<never>((_, reject) => {
		rejectStop = reject;
	});
	const cancel = () => {
		rejectStop(signal.reason ?? new Error(timeoutMessage));
		void conversion.cancel().catch(() => {});
	};
	try {
		signal.throwIfAborted();
		signal.addEventListener("abort", cancel, { once: true });
		let idleSeconds = 0;
		let idleLimit = 30;
		if (watchIdle) {
			timer = setInterval(() => {
				if (idleLimit === 30 && output.state === "finalizing") {
					idleSeconds = 0;
					idleLimit = 120;
				}
				idleSeconds += 1;
				if (idleSeconds >= idleLimit) cancel();
			}, 1000);
			// Progress can end early: MP4s recorded in Chrome state a length that is too short.
			output.target.on("write", () => {
				idleSeconds = 0;
			});
		}
		let previous = 0;
		conversion.onProgress = (value) => {
			if (signal.aborted || value <= previous) return;
			previous = value;
			idleSeconds = 0;
			onProgress(value);
		};
		await Promise.race([conversion.execute(), stopped]);
		signal.throwIfAborted();
	} finally {
		clearInterval(timer);
		conversion.onProgress = undefined;
		signal.removeEventListener("abort", cancel);
	}
}
