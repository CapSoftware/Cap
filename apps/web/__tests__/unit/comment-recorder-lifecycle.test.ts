// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	camera: vi.fn(),
	display: vi.fn(),
	mic: vi.fn(),
	mixer: vi.fn(),
}));

vi.mock("@cap/recorder-core/capture-streams", () => ({
	acquireCameraStream: vi.fn(),
	acquireCameraWithMicStream: mocks.camera,
	acquireDisplayStream: mocks.display,
	acquireMicStream: mocks.mic,
	createAudioMixer: mocks.mixer,
	getCaptureErrorMessage: (error: Error) => error.message,
}));

import { useCommentRecorder } from "@/app/s/[videoId]/_components/timeline/recording/useCommentRecorder";

class Track extends EventTarget {
	kind: "audio" | "video";
	readyState: MediaStreamTrackState = "live";
	stop = vi.fn(() => {
		this.readyState = "ended";
	});

	constructor(kind: "audio" | "video") {
		super();
		this.kind = kind;
	}

	end() {
		this.readyState = "ended";
		this.dispatchEvent(new Event("ended"));
	}

	getSettings() {
		return {};
	}
}

class Stream {
	constructor(private readonly tracks: Track[]) {}

	getTracks() {
		return this.tracks;
	}

	getVideoTracks() {
		return this.tracks.filter((track) => track.kind === "video");
	}

	getAudioTracks() {
		return this.tracks.filter((track) => track.kind === "audio");
	}
}

class Recorder {
	static isTypeSupported = () => true;
	static last: Recorder;
	static stopError = false;
	static stopEmpty = false;
	static startError: Error | null = null;

	state: RecordingState = "inactive";
	ondataavailable: ((event: BlobEvent) => void) | null = null;
	onstop: ((event: Event) => void) | null = null;
	onerror: ((event: Event) => void) | null = null;
	mimeType = "video/webm";

	constructor(private readonly stream: Stream) {
		Recorder.last = this;
	}

	start() {
		if (Recorder.startError) throw Recorder.startError;
		if (this.stream.getVideoTracks()[0]?.readyState === "ended") {
			throw new DOMException("The video track ended", "InvalidStateError");
		}
		this.state = "recording";
	}

	stop() {
		this.state = "inactive";
		if (Recorder.stopError || Recorder.stopEmpty)
			queueMicrotask(() => {
				if (Recorder.stopError) {
					const error = new Event("error");
					Object.defineProperty(error, "target", { value: this });
					Object.defineProperty(error, "error", {
						value: new Error("Encoder failed"),
					});
					this.onerror?.(error);
				}
				const stopped = new Event("stop");
				Object.defineProperty(stopped, "target", { value: this });
				this.onstop?.(stopped);
			});
	}
}

const deferred = <T>() => {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => {
		resolve = done;
	});
	return { promise, resolve };
};

describe("comment recorder lifecycle", () => {
	let root: Root;
	let container: HTMLDivElement;
	let recorder: ReturnType<typeof useCommentRecorder>;

	beforeEach(async () => {
		vi.clearAllMocks();
		Recorder.startError = null;
		Recorder.stopError = false;
		Recorder.stopEmpty = false;
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		vi.stubGlobal("MediaStream", Stream);
		vi.stubGlobal("MediaRecorder", Recorder);
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		function Harness() {
			recorder = useCommentRecorder({
				onFinish: vi.fn(),
				selectedCameraId: null,
				selectedMicId: "mic",
			});
			return null;
		}
		await act(async () => root.render(createElement(Harness)));
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	it("releases capture when screen sharing ends during microphone setup", async () => {
		const videoTrack = new Track("video");
		const micTrack = new Track("audio");
		const mixedTrack = new Track("audio");
		const displayStream = new Stream([videoTrack]);
		const micStream = new Stream([micTrack]);
		const closeMixer = vi.fn(async () => {});
		const pendingMic = deferred<Stream>();
		const start = vi.spyOn(Recorder.prototype, "start");
		mocks.display.mockResolvedValue(displayStream);
		mocks.mic.mockReturnValue(pendingMic.promise);
		mocks.mixer.mockResolvedValue({
			context: {},
			stream: new Stream([mixedTrack]),
			setMicStream: vi.fn(),
			close: closeMixer,
		});

		let starting!: Promise<void>;
		await act(async () => {
			starting = recorder.startScreen();
			await Promise.resolve();
		});
		expect(recorder.phase).toBe("requesting");

		videoTrack.end();
		await act(async () => {
			pendingMic.resolve(micStream);
			await starting;
		});

		expect(recorder.phase).toBe("idle");
		expect(recorder.error).toBe(
			"The recording source ended before recording could start.",
		);
		expect(start).not.toHaveBeenCalled();
		expect(videoTrack.stop).toHaveBeenCalled();
		expect(micTrack.stop).toHaveBeenCalled();
		expect(mixedTrack.stop).toHaveBeenCalled();
		expect(closeMixer).toHaveBeenCalled();
	});

	it("releases capture when MediaRecorder rejects a live source", async () => {
		const videoTrack = new Track("video");
		mocks.display.mockResolvedValue(new Stream([videoTrack]));
		mocks.mic.mockRejectedValue(new Error("No microphone"));
		Recorder.startError = new DOMException(
			"The recorder could not start",
			"InvalidStateError",
		);

		await act(async () => recorder.startScreen());

		expect(recorder.phase).toBe("idle");
		expect(recorder.error).toBe(
			"Recording couldn't start. Please choose the source again.",
		);
		expect(videoTrack.stop).toHaveBeenCalled();
	});
	it.each([true, false])(
		"releases video capture after an unexpected browser stop (error: %s)",
		async (error) => {
			const video = new Track("video");
			mocks.display.mockResolvedValue(new Stream([video]));
			mocks.mic.mockRejectedValue(new Error("No microphone"));
			await act(async () => recorder.startScreen());
			expect(recorder.phase).toBe("recording");
			const target = Recorder.last;
			await act(async () => {
				if (error) {
					const event = new Event("error");
					Object.defineProperty(event, "target", { value: target });
					Object.defineProperty(event, "error", {
						value: new Error("Encoder failed"),
					});
					target.onerror?.(event);
				}
				target.state = "inactive";
				const event = new Event("stop");
				Object.defineProperty(event, "target", { value: target });
				target.onstop?.(event);
			});
			expect(video.stop).toHaveBeenCalled();
			expect(recorder.phase).toBe("idle");
			expect(recorder.error).toContain("stopped unexpectedly");
		},
	);
	it("says so when a take ends without any data", async () => {
		mocks.display.mockResolvedValue(new Stream([new Track("video")]));
		mocks.mic.mockRejectedValue(new Error("No microphone"));
		await act(async () => recorder.startScreen());
		Recorder.stopEmpty = true;
		await act(async () => recorder.stop());
		expect(recorder.phase).toBe("idle");
		expect(recorder.error).toContain("Please try again");
	});
	it("releases a late microphone after a failed start, and opens the camera again", async () => {
		const camera = () => new Stream([new Track("video"), new Track("audio")]);
		const lateTrack = new Track("audio");
		const pendingMic = deferred<Stream>();
		mocks.camera.mockImplementation(async () => camera());
		mocks.mic.mockReturnValue(pendingMic.promise);
		mocks.mixer.mockRejectedValue(new Error("No mixer"));
		await act(async () => recorder.openCamera());
		expect(recorder.phase).toBe("ready");
		let switching!: Promise<void>;
		await act(async () => {
			switching = recorder.switchMic("other-mic");
		});
		Recorder.startError = new Error("Encoder unavailable");
		await act(async () => recorder.startCameraRecording());
		expect(recorder.phase).toBe("idle");
		expect(recorder.error).not.toBeNull();
		await act(async () => {
			pendingMic.resolve(new Stream([lateTrack]));
			await switching;
		});
		expect(lateTrack.stop).toHaveBeenCalled();

		Recorder.startError = null;
		await act(async () => recorder.openCamera());
		expect(recorder.phase).toBe("ready");
		expect(recorder.error).toBeNull();
		await act(async () => recorder.startCameraRecording());
		expect(recorder.phase).toBe("recording");
		Recorder.stopEmpty = true;
		await act(async () => recorder.stop());
	});
	it.each(["ready", "failed"])(
		"drops a start when the camera is opened again before the mixer is %s",
		async (outcome) => {
			const reopened = new Track("video");
			const replaced = [new Track("video"), new Track("audio")];
			const close = vi.fn(async () => {});
			let settle = () => {};
			mocks.camera
				.mockResolvedValueOnce(new Stream(replaced))
				.mockResolvedValueOnce(new Stream([reopened, new Track("audio")]));
			mocks.mixer.mockReturnValueOnce(
				new Promise((resolve, reject) => {
					settle = () =>
						outcome === "ready"
							? resolve({ context: {}, stream: new Stream([]), close })
							: reject(new Error("No mixer"));
				}),
			);
			await act(async () => recorder.openCamera());
			let starting!: Promise<void>;
			await act(async () => {
				starting = recorder.startCameraRecording();
			});
			await act(async () => recorder.openCamera());
			await act(async () => {
				settle();
				await starting;
			});
			expect(recorder.phase).toBe("ready");
			expect(recorder.error).toBeNull();
			expect(reopened.stop).not.toHaveBeenCalled();
			for (const track of replaced) expect(track.readyState).toBe("ended");
			expect(close).toHaveBeenCalledTimes(outcome === "ready" ? 1 : 0);
		},
	);
	it("reports a video encoder error received while stopping", async () => {
		const video = new Track("video");
		mocks.display.mockResolvedValue(new Stream([video]));
		mocks.mic.mockRejectedValue(new Error("No microphone"));
		await act(async () => recorder.startScreen());
		Recorder.stopError = true;
		await act(async () => recorder.stop());
		expect(video.stop).toHaveBeenCalled();
		expect(recorder.phase).toBe("idle");
		expect(recorder.error).toContain("stopped unexpectedly");
	});
});
