import { getSupportedMimeType } from "./core/mime-types";
import {
	acquireStreams,
	buildCompositeStream,
	type ManagedStreams,
	releaseStreams,
} from "./core/stream-manager";
import type {
	RecorderEventMap,
	RecorderOptions,
	RecorderPhase,
	RecorderUpload,
	RecordingResult,
} from "./types";
import { MultipartClient } from "./upload/multipart-client";

export type {
	RecorderEventMap,
	RecorderOptions,
	RecorderPhase,
	RecorderUpload,
	RecordingResult,
};

const DEFAULT_API_BASE = "https://cap.so";

type EventHandler<K extends keyof RecorderEventMap> = (
	event: RecorderEventMap[K],
) => void;

const nowMs = () => Math.floor(performance.now());

export class CapRecorder {
	private options: Required<
		Pick<RecorderOptions, "createUpload" | "apiBase" | "mode">
	> &
		RecorderOptions;
	private _phase: RecorderPhase = "idle";
	private _videoId: string | null = null;
	private _durationMs = 0;
	private recorder: MediaRecorder | null = null;
	private recordingStopped = Promise.resolve();
	private streams: ManagedStreams | null = null;
	private startup: AbortController | null = null;
	private notifyingResult = false;
	private chunks: Blob[] = [];
	private durationInterval: ReturnType<typeof setInterval> | null = null;
	private accumulatedMs = 0;
	private lastResumeTime = 0;
	private selectedMimeType = "";
	private maxDurationMs: number;
	private maxDurationTimeout: ReturnType<typeof setTimeout> | null = null;
	private limitMs = 0;
	private startLimitTimer: (() => void) | null = null;
	private listeners = new Map<
		string,
		Set<EventHandler<keyof RecorderEventMap>>
	>();

	constructor(options: RecorderOptions) {
		this.options = {
			...options,
			apiBase: options.apiBase ?? DEFAULT_API_BASE,
			mode: options.mode ?? "fullscreen",
		};
		this.maxDurationMs = options.maxDurationMs ?? 4 * 60 * 60 * 1000;
	}

	get phase(): RecorderPhase {
		return this._phase;
	}

	get videoId(): string | null {
		return this._videoId;
	}

	get durationMs(): number {
		return this._durationMs;
	}

	on<K extends keyof RecorderEventMap>(
		event: K,
		handler: EventHandler<K>,
	): () => void {
		if (!this.listeners.has(event)) {
			this.listeners.set(event, new Set());
		}
		const registeredHandler = handler as EventHandler<keyof RecorderEventMap>;
		const set = this.listeners.get(event);
		if (set) set.add(registeredHandler);
		return () => {
			this.listeners.get(event)?.delete(registeredHandler);
		};
	}

	private emit<K extends keyof RecorderEventMap>(
		event: K,
		data: RecorderEventMap[K],
	) {
		const handlers = this.listeners.get(event);
		if (handlers) {
			for (const handler of handlers) {
				try {
					handler(data);
				} catch (err) {
					console.error(`CapRecorder: error in "${event}" handler:`, err);
				}
			}
		}
	}

	private setPhase(phase: RecorderPhase) {
		this._phase = phase;
		this.emit("phasechange", { phase });
	}

	private finish<K extends "complete" | "error">(
		phase: K,
		event: RecorderEventMap[K],
	) {
		this.cleanup();
		this.notifyingResult = true;
		try {
			this.setPhase(phase);
			this.emit(phase, event);
		} finally {
			this.notifyingResult = false;
		}
	}

	async start(options?: Pick<RecorderOptions, "maxDurationMs">): Promise<void> {
		if (
			this.startup ||
			(this._phase !== "idle" &&
				this._phase !== "error" &&
				this._phase !== "complete")
		) {
			throw new Error(`Cannot start from phase "${this._phase}"`);
		}
		const maxDurationMs = options?.maxDurationMs ?? this.maxDurationMs;
		const startup = new AbortController();
		this.startup = startup;
		if (this.notifyingResult) {
			await Promise.resolve();
			if (startup.signal.aborted) return;
		}
		const resetDuration = this._durationMs !== 0;
		this._videoId = null;
		this._durationMs = 0;

		try {
			if (resetDuration) {
				this.emit("durationchange", { durationMs: 0 });
				if (startup.signal.aborted) return;
			}
			this.setPhase("requesting-permission");
			if (startup.signal.aborted) return;

			const streams = await acquireStreams(
				{
					mode: this.options.mode,
					camera: this.options.camera,
					microphone: this.options.microphone,
					systemAudio: this.options.systemAudio,
				},
				startup.signal,
			);
			if (startup.signal.aborted) {
				releaseStreams(streams);
				return;
			}
			this.streams = streams;

			const composite = await buildCompositeStream(streams);
			if (startup.signal.aborted) return;
			if (composite.getTracks().length === 0) {
				throw new Error("No media tracks available");
			}

			const mimeType = getSupportedMimeType();
			this.selectedMimeType = mimeType;
			const recorder = new MediaRecorder(composite, {
				mimeType: mimeType || undefined,
			});
			this.recorder = recorder;
			this.recordingStopped = new Promise<void>((resolve) => {
				recorder.onstop = () => {
					resolve();
					// If every track ends during a pause, only the limit is left to finish.
					if (this.recorder === recorder && this._phase === "paused") {
						this.startLimitTimer?.();
					}
				};
			});

			this.chunks = [];
			this.recorder.ondataavailable = (e) => {
				if (this.recorder === recorder && e.data.size > 0) {
					this.chunks.push(e.data);
				}
			};

			const stop = () => {
				if (this.recorder !== recorder) return;
				this.stop().catch((error: unknown) => {
					if (error instanceof DOMException && error.name === "AbortError") {
						return;
					}
					console.error("CapRecorder: failed to stop recording:", error);
				});
			};

			if (this.streams.display) {
				const videoTrack = this.streams.display.getVideoTracks()[0];
				if (videoTrack) {
					videoTrack.onended = stop;
				}
			}

			this.recorder.start(1000);
			this.accumulatedMs = 0;
			this.lastResumeTime = nowMs();
			this.limitMs = maxDurationMs;
			this.startLimitTimer = () => {
				if (this.maxDurationTimeout) clearTimeout(this.maxDurationTimeout);
				this.maxDurationTimeout = setTimeout(
					stop,
					Math.max(0, maxDurationMs - this.accumulatedMs),
				);
			};
			this.startTimers();
			this.setPhase("recording");
		} catch (error) {
			if (startup.signal.aborted) return;
			this.finish("error", {
				error: error instanceof Error ? error : new Error(String(error)),
			});
			throw error;
		}
	}

	pause(): void {
		if (this._phase !== "recording" || !this.recorder) return;
		this.accumulatedMs += nowMs() - this.lastResumeTime;
		this.recorder.pause();
		this.stopTimers();
		if (this.accumulatedMs >= this.limitMs) this.startLimitTimer?.();
		this.setPhase("paused");
	}

	resume(): void {
		if (this._phase !== "paused" || !this.recorder) return;
		this.recorder.resume();
		this.lastResumeTime = nowMs();
		this.startTimers();
		this.setPhase("recording");
	}

	async stop(): Promise<RecordingResult> {
		if (
			(this._phase !== "recording" && this._phase !== "paused") ||
			!this.recorder
		) {
			throw new Error(`Cannot stop from phase "${this._phase}"`);
		}

		const recorder = this.recorder;
		const streams = this.streams;
		const stopped = this.recordingStopped;
		this._durationMs =
			this.accumulatedMs +
			(this._phase === "recording" ? nowMs() - this.lastResumeTime : 0);
		this.setPhase("stopping");
		this.stopTimers();

		if (recorder.state !== "inactive") recorder.stop();
		await stopped;
		this.assertCurrentRecording(recorder);
		if (streams) {
			releaseStreams(streams);
			this.streams = null;
		}
		return this.uploadRecording(recorder);
	}

	destroy(): void {
		if (this.recorder && this.recorder.state !== "inactive") {
			this.recorder.stop();
		}
		this.cleanup();
		this.setPhase("idle");
	}

	private assertCurrentRecording(recorder: MediaRecorder) {
		if (this.recorder !== recorder) {
			throw new DOMException("Recording was canceled", "AbortError");
		}
	}

	private async uploadRecording(
		recorder: MediaRecorder,
	): Promise<RecordingResult> {
		const durationMs = this._durationMs;
		this.setPhase("uploading");

		try {
			this.assertCurrentRecording(recorder);
			const blob = new Blob(this.chunks, {
				type: this.selectedMimeType || "video/webm",
			});

			const { videoId, token, shareUrl, embedUrl } =
				await this.options.createUpload();
			if (!videoId || !token) {
				throw new Error("createUpload must return a videoId and a token");
			}

			this.assertCurrentRecording(recorder);
			this._videoId = videoId;

			await new MultipartClient(this.options.apiBase, token).uploadBlob(
				videoId,
				blob,
				{ durationMs },
			);
			this.assertCurrentRecording(recorder);

			const result: RecordingResult = {
				videoId,
				shareUrl,
				embedUrl,
			};

			this.finish("complete", result);

			return result;
		} catch (error) {
			this.assertCurrentRecording(recorder);
			const err = error instanceof Error ? error : new Error(String(error));
			this.finish("error", { error: err });
			throw err;
		}
	}

	private startTimers() {
		this.durationInterval = setInterval(() => {
			this._durationMs = this.accumulatedMs + (nowMs() - this.lastResumeTime);
			this.emit("durationchange", { durationMs: this._durationMs });
		}, 100);
		this.startLimitTimer?.();
	}

	private stopTimers() {
		if (this.maxDurationTimeout) {
			clearTimeout(this.maxDurationTimeout);
			this.maxDurationTimeout = null;
		}
		if (this.durationInterval) {
			clearInterval(this.durationInterval);
			this.durationInterval = null;
		}
	}

	private cleanup() {
		this.startup?.abort();
		this.startup = null;
		this.stopTimers();
		this.startLimitTimer = null;
		if (this.streams) {
			releaseStreams(this.streams);
			this.streams = null;
		}
		this.recorder = null;
		this.chunks = [];
	}
}
