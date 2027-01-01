import { audioCaptureError, startToolAudio } from "@/lib/tool-audio";
import { recordingError } from "@/lib/tool-recorder-mime";
import { waitForVideoEvent } from "@/lib/wait-for-video-event";

export class TrimError extends Error {
	constructor(
		readonly reason:
			| "load"
			| "format"
			| "seek"
			| "moved"
			| "hidden"
			| "timeout"
			| "canvas"
			| "audio"
			| "recorder",
		message: string,
	) {
		super(message);
	}
}

export class TrimRecordingError extends TrimError {
	constructor(event?: Event) {
		super("recorder", recordingError);
		const error = event && "error" in event ? event.error : null;
		if (error instanceof DOMException) this.recorderErrorName = error.name;
	}

	readonly recorderErrorName?: string;
}

export function recordTrim({
	video,
	ctx,
	stream,
	mimeType,
	startTime,
	endTime,
	audio,
	isSafari,
	onHiddenWithAudio,
	signal,
	progress,
}: {
	video: HTMLVideoElement;
	ctx: CanvasRenderingContext2D;
	stream: MediaStream;
	mimeType: string;
	startTime: number;
	endTime: number;
	audio?: AudioContext;
	isSafari: boolean;
	onHiddenWithAudio?: (previewRate: number) => void;
	signal: AbortSignal;
	progress: (value: number) => void;
}) {
	const previewRate = video.playbackRate;
	return new Promise<Blob[]>((resolve, reject) => {
		const duration = endTime - startTime;
		let frame = 0;
		let timer: ReturnType<typeof setTimeout>;
		let recorder: MediaRecorder | undefined;
		let started = false;
		let wasHidden = document.hidden;
		let finished = false;
		let flushing = false;
		let generation = 0;
		const chunks: Blob[] = [];
		const stop = () => {
			if (!recorder) return;
			recorder.ondataavailable = null;
			recorder.onstop = null;
			recorder.onerror = null;
			recorder.onstart = null;
			if (recorder.state !== "inactive") recorder.stop();
			recorder = undefined;
			started = false;
			chunks.length = 0;
		};
		const clear = () => {
			generation++;
			clearTimeout(timer);
			cancelAnimationFrame(frame);
			video.pause();
		};
		const cleanup = () => {
			finished = true;
			clear();
			video.removeEventListener("ended", finish);
			video.removeEventListener("seeking", moved);
			signal.removeEventListener("abort", cancel);
			document.removeEventListener("visibilitychange", visibility);
		};
		const fail = (reason: unknown) => {
			cleanup();
			stop();
			reject(reason);
		};
		const cancel = () =>
			fail(signal.reason ?? new DOMException("Cancelled", "AbortError"));
		const timedOut = () =>
			fail(
				new TrimError(
					"timeout",
					"Could not continue trimming. Keep this tab open and try again.",
				),
			);
		const draw = () =>
			ctx.drawImage(video, 0, 0, ctx.canvas.width, ctx.canvas.height);
		const stopRecording = () => {
			if (finished || !recorder) return;
			cleanup();
			try {
				recorder.stop();
			} catch {
				fail(new TrimRecordingError());
			}
		};
		const finish = () => {
			if (finished || flushing || !recorder) return;
			if (video.seeking) return moved();
			try {
				if (recorder.state === "paused") recorder.resume();
				if (!isSafari || recorder.state !== "recording") {
					stopRecording();
					return;
				}
				clear();
				flushing = true;
				const drawLast = () => {
					if (finished || !ctx.canvas.width || !ctx.canvas.height) return;
					ctx.drawImage(ctx.canvas, 0, 0);
					frame = requestAnimationFrame(drawLast);
				};
				timer = setTimeout(stopRecording, 1000);
				drawLast();
				recorder.requestData();
			} catch {
				stopRecording();
			}
		};
		const capture = () => {
			if (finished || recorder?.state !== "recording") return;
			if (video.currentTime >= endTime || video.ended) {
				finish();
				return;
			}
			if (!video.seeking && video.readyState >= 2) draw();
			progress(
				Math.min(
					99,
					Math.round(((video.currentTime - startTime) / duration) * 100),
				),
			);
			frame = requestAnimationFrame(capture);
		};
		const play = async () => {
			const turn = ++generation;
			clearTimeout(timer);
			timer = setTimeout(timedOut, recorder ? 4000 : 20000);
			try {
				if (audio && audio.state !== "running") {
					try {
						await startToolAudio(audio, signal);
					} catch {
						throw new TrimError("audio", audioCaptureError);
					}
					if (turn !== generation) return;
				}
				let firstLanding: number | undefined;
				for (let seeks = 0; !recorder; seeks++) {
					const time = video.currentTime;
					const atStart =
						seeks === 0
							? time === startTime
							: Math.abs(time - startTime) <= 0.1 ||
								(time > startTime && time === firstLanding);
					if (
						atStart &&
						time < endTime &&
						!video.seeking &&
						(seeks > 0 ||
							video.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA)
					) {
						break;
					}
					const seekError = new TrimError(
						"seek",
						"Could not reach the start of the trim. Try again.",
					);
					if (seeks === 2) throw seekError;
					if (seeks === 1) firstLanding = time;
					await waitForVideoEvent(
						video,
						"seeked",
						() => {
							video.currentTime = startTime;
						},
						signal,
					).catch(() => {
						throw seekError;
					});
					if (turn !== generation) return;
				}
				draw();
				if (recorder) {
					recorder.resume();
				} else {
					recorder = new MediaRecorder(stream, {
						mimeType,
						videoBitsPerSecond: 5000000,
					});
					recorder.onstart = () => {
						started = true;
					};
					recorder.ondataavailable = (event) => {
						if (event.data.size) chunks.push(event.data);
						if (flushing) stopRecording();
					};
					recorder.onerror = (event) => fail(new TrimRecordingError(event));
					recorder.onstop = () => {
						if (!finished || chunks.length === 0) {
							fail(new TrimRecordingError());
							return;
						}
						resolve(chunks);
					};
					recorder.start(100);
				}
				if (video.ended) {
					finish();
					return;
				}
				video.playbackRate = 1;
				await video.play();
				if (turn !== generation) return;
				clearTimeout(timer);
				timer = setTimeout(
					timedOut,
					(endTime - video.currentTime) * 1000 + 10000,
				);
				frame = requestAnimationFrame(capture);
			} catch (err) {
				if (turn === generation) {
					if (recorder?.state === "recording" && wasHidden) timedOut();
					else fail(err);
				}
			}
		};
		function moved() {
			if (recorder && !flushing) {
				fail(
					new TrimError(
						"moved",
						"The video was moved while it was being trimmed. Try again.",
					),
				);
			}
		}
		function visibility() {
			if (finished) return;
			if (document.hidden) wasHidden = true;
			if (flushing) return;
			if (recorder && (video.ended || video.currentTime >= endTime)) {
				finish();
				return;
			}
			if (!document.hidden) {
				if (recorder?.state !== "recording") void play();
				return;
			}
			clear();
			if (recorder?.state !== "recording") return;
			if (onHiddenWithAudio) {
				onHiddenWithAudio(previewRate);
				fail(
					new TrimError(
						"hidden",
						"The video stopped because you left this tab. Keep it open and try again.",
					),
				);
				return;
			}
			try {
				// Chrome can write an invalid file when paused before the start event.
				if (started) recorder.pause();
				else stop();
			} catch {
				timedOut();
			}
		}
		signal.addEventListener("abort", cancel, { once: true });
		document.addEventListener("visibilitychange", visibility);
		video.addEventListener("ended", finish);
		video.addEventListener("seeking", moved);
		if (!document.hidden) void play();
	}).finally(() => {
		video.playbackRate = previewRate;
		for (const track of stream.getVideoTracks?.() ?? []) track.stop();
	});
}
