import { afterEach, describe, expect, it, vi } from "vitest";
import { baseType, VoiceRecorder } from "../src/voice";

describe("voice recorder", () => {
	const saved = {
		recorder: (globalThis as { MediaRecorder?: unknown }).MediaRecorder,
		devices: navigator.mediaDevices,
	};
	afterEach(() => {
		(globalThis as { MediaRecorder?: unknown }).MediaRecorder = saved.recorder;
		Object.defineProperty(navigator, "mediaDevices", {
			value: saved.devices,
			configurable: true,
		});
	});

	it("releases the microphone when cancelled during the permission prompt", async () => {
		const stop = vi.fn();
		let grant: (stream: MediaStream) => void = () => {};
		(globalThis as { MediaRecorder?: unknown }).MediaRecorder = Object.assign(
			vi.fn(),
			{ isTypeSupported: () => true },
		);
		Object.defineProperty(navigator, "mediaDevices", {
			value: {
				getUserMedia: () =>
					new Promise<MediaStream>((resolve) => {
						grant = resolve;
					}),
			},
			configurable: true,
		});
		const recorder = new VoiceRecorder();
		const starting = recorder.start();
		recorder.cancel();
		grant({ getTracks: () => [{ stop }] } as unknown as MediaStream);
		await expect(starting).rejects.toThrow();
		expect(stop).toHaveBeenCalledOnce();
		expect(globalThis.MediaRecorder).not.toHaveBeenCalled();
	});

	function fakeMicrophone(chunks: Blob[], mimeType = "audio/webm;codecs=opus") {
		const stop = vi.fn();
		class FakeRecorder {
			static isTypeSupported = () => true;
			state = "inactive";
			mimeType = mimeType;
			ondataavailable?: (event: { data: Blob }) => void;
			onstop?: () => void;
			onerror?: () => void;
			start() {
				this.state = "recording";
			}
			stop() {
				this.state = "inactive";
				for (const data of chunks) this.ondataavailable?.({ data });
				queueMicrotask(() => this.onstop?.());
			}
		}
		(globalThis as { MediaRecorder?: unknown }).MediaRecorder = FakeRecorder;
		Object.defineProperty(navigator, "mediaDevices", {
			value: {
				getUserMedia: async () =>
					({ getTracks: () => [{ stop }] }) as unknown as MediaStream,
			},
			configurable: true,
		});
		return stop;
	}

	it("returns the clip as audio and releases the microphone", async () => {
		const stop = fakeMicrophone([new Blob(["abc"])], "video/webm;codecs=opus");
		const recorder = new VoiceRecorder();
		await recorder.start();
		const memo = await recorder.stop();
		expect(memo.mimeType).toBe("audio/webm");
		expect(memo.blob.type).toBe("audio/webm");
		expect(memo.blob.size).toBe(3);
		expect(stop).toHaveBeenCalledOnce();
	});

	it("refuses an empty clip", async () => {
		fakeMicrophone([new Blob([])]);
		const recorder = new VoiceRecorder();
		await recorder.start();
		await expect(recorder.stop()).rejects.toThrow("Nothing was recorded.");
	});

	it("calls back at the limit the caller sets", async () => {
		vi.useFakeTimers();
		try {
			fakeMicrophone([new Blob(["abc"])]);
			const onLimit = vi.fn();
			const recorder = new VoiceRecorder(onLimit, 119_500);
			await recorder.start();
			vi.advanceTimersByTime(119_499);
			expect(onLimit).not.toHaveBeenCalled();
			vi.advanceTimersByTime(1);
			expect(onLimit).toHaveBeenCalledOnce();
			recorder.cancel();
		} finally {
			vi.useRealTimers();
		}
	});

	it("names audio by its base type", () => {
		expect(baseType("audio/mp4; codecs=mp4a.40.2")).toBe("audio/mp4");
		expect(baseType("video/webm;codecs=opus")).toBe("audio/webm");
	});

	it("releases the microphone when the recorder cannot be made", async () => {
		const stop = vi.fn();
		(globalThis as { MediaRecorder?: unknown }).MediaRecorder = Object.assign(
			vi.fn(() => {
				throw new Error("NotSupportedError");
			}),
			{ isTypeSupported: () => true },
		);
		Object.defineProperty(navigator, "mediaDevices", {
			value: {
				getUserMedia: async () =>
					({ getTracks: () => [{ stop }] }) as unknown as MediaStream,
			},
			configurable: true,
		});
		await expect(new VoiceRecorder().start()).rejects.toThrow(
			"Recording failed.",
		);
		expect(stop).toHaveBeenCalledOnce();
	});

	it("asks its caller to stop when the recorder errors, without an unhandled rejection", async () => {
		fakeMicrophone([new Blob(["abc"])]);
		const onLimit = vi.fn();
		const recorder = new VoiceRecorder(onLimit);
		await recorder.start();
		const inner = (recorder as unknown as { recorder: { onerror: () => void } })
			.recorder;
		inner.onerror();
		expect(onLimit).toHaveBeenCalledOnce();
		await expect(recorder.stop()).rejects.toThrow("Recording failed.");
	});
});
