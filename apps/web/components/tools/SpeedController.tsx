"use client";

import { Button } from "@cap/ui";
import { useCallback, useEffect, useRef, useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import { resolveMediaDuration } from "@/lib/media-duration";
import { formatClock } from "@/lib/player-time";
import {
	audioCaptureError,
	canRecordAudioOnly,
	needsAudioTrack,
	startToolAudio,
} from "@/lib/tool-audio";
import {
	detectVideoInputMimeType,
	recordingError,
	selectToolRecorderConfig,
} from "@/lib/tool-recorder-mime";
import {
	type FileRead,
	isAndroid,
	isUnreadable,
	readFileStart,
	readFileStartSoon,
	unreadableFileMessage,
} from "@/lib/unreadable-file";

const SPEED_OPTIONS = [
	{ value: 0.25, label: "0.25x (Very Slow)" },
	{ value: 0.5, label: "0.5x (Slow)" },
	{ value: 0.75, label: "0.75x (Slightly Slow)" },
	{ value: 1.25, label: "1.25x (Slightly Fast)" },
	{ value: 1.5, label: "1.5x (Fast)" },
	{ value: 2, label: "2x (Very Fast)" },
	{ value: 3, label: "3x (Ultra Fast)" },
];

const SUPPORTED_VIDEO_FORMATS = ["mp4", "webm", "mov", "avi", "mkv"];

function recorderErrorName(event: Event) {
	const cause = "error" in event ? event.error : null;
	if (!(cause instanceof DOMException)) return "unknown";
	switch (cause.name) {
		case "UnknownError":
		case "EncodingError":
		case "InvalidModificationError":
		case "InvalidStateError":
		case "SecurityError":
		case "NotSupportedError":
		case "AbortError":
			return cause.name;
		default:
			return "unknown";
	}
}

type RecordingStage =
	| "hidden"
	| "resume"
	| "no_type"
	| "record"
	| "ended"
	| "flush"
	| "stop"
	| "empty_tail"
	| "no_chunks";

class RecordingFailure extends Error {
	constructor(
		readonly details: {
			stage: RecordingStage;
			recorderErrorName?: string;
			recorderType: string;
			chunkCount: number;
			hasAudio: boolean;
			videoWidth: number;
			videoHeight: number;
			progressPercent: number;
		},
		readonly mimeType = details.recorderType,
	) {
		super(
			details.stage === "hidden"
				? "The video stopped because you left this tab. Keep it open and try again."
				: details.stage === "resume"
					? "This browser couldn't resume the video. Keep this tab visible and try again."
					: recordingError,
		);
	}
}

function recordingRetry({ details, mimeType }: RecordingFailure) {
	if (document.hidden) return;
	let { recorderType } = details;
	if (details.stage !== "empty_tail") {
		const emptyMp4 = details.stage === "no_chunks" && mimeType === "video/mp4";
		if (
			(!emptyMp4 && !mimeType.includes("avc1")) ||
			(!details.recorderErrorName && details.stage !== "no_chunks")
		)
			return;
		const audio = details.hasAudio ? ",opus" : "";
		const alternative = [
			`video/mp4;codecs=vp9${audio}`,
			`video/webm;codecs=vp9${audio}`,
			`video/webm;codecs=vp8${audio}`,
		].find((type) => MediaRecorder.isTypeSupported(type));
		if (!alternative) return;
		recorderType = alternative;
	}
	return {
		firstStage: details.stage,
		firstRecorderType: details.recorderType,
		firstRecorderErrorName: details.recorderErrorName,
		firstChunkCount: details.chunkCount,
		firstProgressPercent: details.progressPercent,
		recorderType,
	};
}

class VideoLoadError extends Error {
	readonly details;
	constructor(video: HTMLVideoElement, stage?: "no_picture") {
		super("Error loading video");
		this.details = {
			mediaErrorCode: video.error?.code,
			stage,
			mediaErrorMessage: stage
				? undefined
				: video.error?.message?.slice(0, 120),
		};
	}

	get displayMessage() {
		switch (this.details.stage ?? this.details.mediaErrorCode) {
			case "no_picture":
			case 4:
				return "This browser can't open this video's format. Try the latest Chrome or Edge on a computer.";
			case 3:
				return "This browser couldn't read all of this video. Try the latest Chrome or Edge on a computer.";
			default:
				return this.message;
		}
	}
}

export const SpeedController = () => {
	const [file, setFile] = useState<File | null>(null);
	const [isProcessing, setIsProcessing] = useState(false);
	const [progress, setProgress] = useState(0);
	const [outputUrl, setOutputUrl] = useState<string | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [offerFiles, setOfferFiles] = useState(false);
	const [isDragging, setIsDragging] = useState(false);
	const [selectedSpeed, setSelectedSpeed] = useState<number>(1.5);
	const [videoInfo, setVideoInfo] = useState<{
		duration: number | null;
		start?: number;
		dimensions: string;
	} | null>(null);
	const [isSafari, setIsSafari] = useState(false);
	const [selectedMimeType, setSelectedMimeType] = useState<string>("");

	const fileInputRef = useRef<HTMLInputElement>(null);
	const filesInputRef = useRef<HTMLInputElement>(null);
	const choiceRef = useRef<{
		picker?: "photos" | "files";
		fileReadWhenChosen?: FileRead;
		previewOpened?: boolean;
	}>({});
	const videoPreviewRef = useRef<HTMLVideoElement | null>(null);
	const videoRef = useRef<HTMLVideoElement | null>(null);
	const mediaRecorderRef = useRef<MediaRecorder | null>(null);
	const recordedChunksRef = useRef<Blob[]>([]);
	const durationReadRef = useRef<AbortController | null>(null);
	const cancelProcessingRef = useRef<(() => void) | null>(null);
	const outputUrlRef = useRef<string | null>(null);
	outputUrlRef.current = outputUrl;

	const handleFileChange = (
		e: React.ChangeEvent<HTMLInputElement>,
		picker: "photos" | "files",
	) => {
		const selectedFile = e.target.files?.[0];
		if (selectedFile) {
			validateAndSetFile(selectedFile, isAndroid() ? picker : undefined);
		}
	};

	const validateAndSetFile = (
		selectedFile: File,
		picker?: "photos" | "files",
	) => {
		if (isProcessing) return;

		setError(null);
		setOutputUrl(null);
		setVideoInfo(null);

		const isVideoFile =
			selectedFile.type.startsWith("video/") ||
			SUPPORTED_VIDEO_FORMATS.some((format) =>
				selectedFile.name.toLowerCase().endsWith(`.${format}`),
			);

		if (!isVideoFile) {
			setError("Please select a valid video file.");
			trackEvent("speed_controller_invalid_file_type", {
				fileType: selectedFile.type,
			});
			return;
		}

		if (selectedFile.size > 500 * 1024 * 1024) {
			setError("File size exceeds 500MB limit.");
			trackEvent("speed_controller_file_too_large", {
				fileSize: selectedFile.size,
			});
			return;
		}

		choiceRef.current = { picker };
		setOfferFiles(false);
		setFile(selectedFile);
		trackEvent("speed_controller_file_selected", {
			fileSize: selectedFile.size,
			fileType: selectedFile.type,
			picker,
		});
	};

	const discardUnreadableFile = useCallback(() => {
		choiceRef.current = {};
		setFile(null);
		setError(unreadableFileMessage());
		setOfferFiles(isAndroid());
		// Lets the same file be chosen again.
		if (fileInputRef.current) fileInputRef.current.value = "";
	}, []);

	useEffect(() => {
		if (!file) return;
		const choice = choiceRef.current;
		const videoElement = document.createElement("video");
		const url = URL.createObjectURL(file);
		const controller = new AbortController();
		const { signal } = controller;
		const dispose = () => {
			if (signal.aborted) return;
			controller.abort();
			videoElement.onloadedmetadata = null;
			videoElement.onerror = null;
			videoElement.removeAttribute("src");
			videoElement.load();
			URL.revokeObjectURL(url);
		};
		videoElement.preload = "metadata";
		videoElement.onloadedmetadata = async () => {
			choice.previewOpened = true;
			const dimensions = `${videoElement.videoWidth}x${videoElement.videoHeight}`;
			setVideoInfo({ dimensions, duration: null });
			const duration = await resolveMediaDuration(videoElement, {
				signal,
			}).catch(() => null);
			if (signal.aborted) return;
			if (duration !== null) {
				const start = videoElement.seekable.length
					? videoElement.seekable.start(0)
					: 0;
				setVideoInfo({ dimensions, duration, start });
			}
			dispose();
		};
		videoElement.onerror = () => {
			choice.previewOpened = false;
			dispose();
		};
		videoElement.src = url;
		const lastAttempt = durationReadRef.current;
		let replaced = false;
		void readFileStart(file).then((fileRead) => {
			choice.fileReadWhenChosen = fileRead;
			if (replaced || !isUnreadable(fileRead)) return;
			// Once processing has started, its own failure shows the message.
			if (durationReadRef.current !== lastAttempt) return;
			trackEvent("speed_controller_file_unreadable", {
				fileSize: file.size,
				fileType: file.type,
				...choice,
			});
			discardUnreadableFile();
		});
		return () => {
			replaced = true;
			dispose();
		};
	}, [file, discardUnreadableFile]);

	useEffect(() => () => durationReadRef.current?.abort(), []);
	useEffect(() => {
		return () => {
			cancelProcessingRef.current?.();
			if (outputUrlRef.current) {
				URL.revokeObjectURL(outputUrlRef.current);
				outputUrlRef.current = null;
			}
		};
	}, []);

	const handleDragOver = (e: React.DragEvent) => {
		e.preventDefault();
		setIsDragging(true);
	};

	const handleDragLeave = (e: React.DragEvent) => {
		e.preventDefault();
		setIsDragging(false);
	};

	const handleDrop = (e: React.DragEvent) => {
		e.preventDefault();
		setIsDragging(false);

		const droppedFile = e.dataTransfer.files[0];
		if (droppedFile) {
			validateAndSetFile(droppedFile);
		}
	};

	const processVideo = async () => {
		if (!file) return;

		setIsProcessing(true);
		setError(null);
		setProgress(0);

		const controller = new AbortController();
		const { signal } = controller;
		durationReadRef.current = controller;

		const action = selectedSpeed < 1 ? "slowing_down" : "speeding_up";
		trackEvent("speed_controller_action_started", {
			action,
			fileSize: file.size,
			speedFactor: selectedSpeed,
		});

		const tab = { wasHidden: document.hidden };
		let retry: ReturnType<typeof recordingRetry>;
		let retryErrorName: string | undefined;
		try {
			console.log(`Starting video speed adjustment: ${selectedSpeed}x`);
			console.log(`Input file: ${file.name}, size: ${file.size} bytes`);

			const fileUrl = URL.createObjectURL(file);
			try {
				let audio: AudioContext | null;
				try {
					audio = new AudioContext();
				} catch {
					audio = null;
				}
				const ready = audio
					? startToolAudio(audio, signal).then(
							() => audio,
							() => null,
						)
					: Promise.resolve(null);
				try {
					try {
						await adjustVideoSpeed(fileUrl, signal, file, ready, tab);
					} catch (error) {
						if (!(error instanceof RecordingFailure) || signal.aborted)
							throw error;
						retry = recordingRetry(error);
						if (!retry) throw error;
						setProgress(0);
						try {
							await adjustVideoSpeed(
								fileUrl,
								signal,
								file,
								ready,
								tab,
								retry.recorderType,
							);
						} catch (retryError) {
							if (signal.aborted || !(retryError instanceof DOMException))
								throw retryError;
							retryErrorName = retryError.name;
							throw error;
						}
					}
				} finally {
					controller.abort();
					if (audio) void audio.close().catch(() => {});
				}
			} finally {
				URL.revokeObjectURL(fileUrl);
			}
		} catch (err: unknown) {
			if (err === signal.reason) return;
			if (err instanceof DOMException && err.name === "AbortError") {
				return;
			}
			console.error("Detailed processing error:", err);

			const choice = choiceRef.current;
			const fileRead =
				err instanceof VideoLoadError
					? await readFileStartSoon(file)
					: undefined;

			let errorMessage = "Processing failed: ";
			if (err instanceof VideoLoadError) {
				errorMessage += err.displayMessage;
			} else if (err instanceof Error && err.message) {
				errorMessage += err.message;
			} else if (typeof err === "string") {
				errorMessage += err;
			} else {
				errorMessage += "Unknown error occurred during processing";
			}

			if (isUnreadable(fileRead)) discardUnreadableFile();
			else setError(errorMessage);

			trackEvent("speed_controller_action_failed", {
				action,
				fileSize: file.size,
				error: err instanceof Error ? err.message : "Unknown error",
				retried: !!retry,
				wasHidden: tab.wasHidden,
				...(err instanceof VideoLoadError || err instanceof RecordingFailure
					? err.details
					: {}),
				...retry,
				retryErrorName,
				speedFactor: selectedSpeed,
				...choice,
				fileRead,
			});
		} finally {
			setIsProcessing(false);
		}
	};

	const adjustVideoSpeed = async (
		videoUrl: string,
		signal: AbortSignal,
		inputFile: File,
		audioReady: Promise<AudioContext | null>,
		tab: { wasHidden: boolean },
		retryType?: string,
	): Promise<void> => {
		return new Promise((resolve, reject) => {
			const video = document.createElement("video");
			videoRef.current = video;
			let wasHidden = document.hidden;
			tab.wasHidden ||= wasHidden;
			let onVisibilityChange: (() => void) | undefined;
			const rememberHidden = () => {
				wasHidden ||= document.hidden;
				tab.wasHidden ||= document.hidden;
				onVisibilityChange?.();
			};
			document.addEventListener("visibilitychange", rememberHidden);
			video.src = videoUrl;
			video.muted = false;
			let settled = false;

			const rejectOnce = (err: unknown) => {
				if (settled) return;
				settled = true;
				document.removeEventListener("visibilitychange", rememberHidden);
				cancelProcessingRef.current = null;
				video.oncanplay = null;
				video.onended = null;
				video.onerror = null;
				video.removeAttribute("src");
				video.load();
				videoRef.current = null;
				reject(err);
			};

			const resolveOnce = () => {
				if (settled) return;
				settled = true;
				document.removeEventListener("visibilitychange", rememberHidden);
				cancelProcessingRef.current = null;
				resolve();
			};

			cancelProcessingRef.current = () => {
				rejectOnce(new DOMException("Processing cancelled", "AbortError"));
			};

			video.oncanplay = async () => {
				// Reading a WebM's duration seeks the video, which fires canplay again.
				video.oncanplay = null;
				let activeStream: MediaStream | null = null;

				try {
					const duration = await resolveMediaDuration(video, { signal });
					if (settled) return;
					const start = video.currentTime;
					const span = duration - start;
					recordedChunksRef.current = [];
					const hasPicture = video.videoWidth > 0 && video.videoHeight > 0;
					const hasAudio = hasPicture
						? await needsAudioTrack(inputFile)
						: await canRecordAudioOnly(inputFile);
					if (settled) return;
					if (!hasPicture && !hasAudio)
						throw new VideoLoadError(video, "no_picture");
					const audioContext = hasAudio ? await audioReady : null;
					if (settled) return;
					const canvas = document.createElement("canvas");
					canvas.width = video.videoWidth;
					canvas.height = video.videoHeight;
					const ctx = canvas.getContext("2d", { alpha: false });

					if (!ctx) {
						throw new Error("Failed to create canvas context");
					}

					const inputFormat = detectVideoInputMimeType(file);
					const { selectedMimeType, includeAudio } = retryType
						? { selectedMimeType: retryType, includeAudio: hasAudio }
						: selectToolRecorderConfig(inputFormat, hasAudio);

					const progressPercent = () => {
						if (!Number.isFinite(span) || span <= 0) return 0;
						const elapsed = video.currentTime - start;
						return Math.min(
							100,
							Math.max(0, Math.floor((elapsed / span) * 100)),
						);
					};

					const recordingDetails = (stage: RecordingStage, event?: Event) => ({
						stage,
						recorderErrorName: event ? recorderErrorName(event) : undefined,
						recorderType: selectedMimeType,
						chunkCount: recordedChunksRef.current.length,
						hasAudio,
						videoWidth: canvas.width,
						videoHeight: canvas.height,
						progressPercent: progressPercent(),
					});
					if (!selectedMimeType)
						throw new RecordingFailure(recordingDetails("no_type"));

					setSelectedMimeType(selectedMimeType);
					console.log(
						`Input format: ${inputFormat}, Selected output format: ${selectedMimeType}`,
					);

					if (hasAudio && !includeAudio) throw new Error(audioCaptureError);

					const stream = canvas.captureStream(60);
					activeStream = stream;

					video.muted = false;
					if (hasAudio) {
						try {
							if (!audioContext || audioContext.state !== "running")
								throw new Error(audioCaptureError);
							const source = audioContext.createMediaElementSource(video);
							const destination = audioContext.createMediaStreamDestination();
							source.connect(destination);
							const [track] = destination.stream.getAudioTracks();
							if (!track || track.readyState === "ended")
								throw new Error(audioCaptureError);
							stream.addTrack(track);
						} catch {
							throw new Error(audioCaptureError);
						}
					}

					const createRecorder = () =>
						new MediaRecorder(stream, {
							mimeType: selectedMimeType,
							videoBitsPerSecond: 5000000,
						});
					let recorder = createRecorder();
					let recorderStarted = false;
					let activeMimeType = "";
					const onStart = () => {
						recorderStarted = true;
						activeMimeType = recorder.mimeType;
					};
					const recordingFailure = (stage: RecordingStage, event?: Event) =>
						new RecordingFailure(
							recordingDetails(stage, event),
							activeMimeType || recorder.mimeType || selectedMimeType,
						);

					let animationFrameId: number | undefined;
					let endDelayTimeout: ReturnType<typeof setTimeout> | undefined;
					let safetyTimeout: ReturnType<typeof setTimeout> | undefined;

					let flushing = false;
					let stopping = false;
					let flushedBytes = 0;
					let emptyFinalChunk = false;
					const stopAfterChunk = () => {
						if (settled || stopping) return;
						stopping = true;
						if (animationFrameId !== undefined)
							cancelAnimationFrame(animationFrameId);
						if (endDelayTimeout !== undefined) clearTimeout(endDelayTimeout);
						if (recorder.state !== "inactive") recorder.stop();
					};
					const onData = (e: BlobEvent) => {
						if (settled) return;
						if (e.data.size > 0) {
							recordedChunksRef.current.push(e.data);
							if (flushing) flushedBytes += e.data.size;
						}
						if (stopping) emptyFinalChunk = e.data.size === 0;
						else if (flushing) stopAfterChunk();
					};

					const onStop = () => {
						if (settled) return;
						if (
							!stopping &&
							recorder.state === "inactive" &&
							!video.ended &&
							wasHidden &&
							!flushing
						) {
							discardRecording(recordingFailure("resume"));
							return;
						}
						recorder.onerror = null;
						if (
							emptyFinalChunk &&
							flushedBytes === 0 &&
							isSafari &&
							!document.hidden
						) {
							discardRecording(
								new RecordingFailure(recordingDetails("empty_tail")),
							);
							return;
						}
						if (recordedChunksRef.current.length === 0) {
							discardRecording(recordingFailure("no_chunks"));
							return;
						}
						if (safetyTimeout !== undefined) {
							clearTimeout(safetyTimeout);
						}
						if (endDelayTimeout !== undefined) {
							clearTimeout(endDelayTimeout);
						}
						if (animationFrameId !== undefined) {
							cancelAnimationFrame(animationFrameId);
						}
						video.onerror = null;
						video.onended = null;
						recorder.ondataavailable = null;
						recorder.onstop = null;
						video.removeAttribute("src");
						video.load();
						for (const track of stream.getTracks?.() ?? []) {
							track.stop?.();
						}

						const chunks = recordedChunksRef.current;
						const blob = new Blob(chunks, {
							type: selectedMimeType.split(";")[0],
						});
						const url = URL.createObjectURL(blob);

						setOutputUrl(url);

						trackEvent("speed_controller_action_completed", {
							action: selectedSpeed < 1 ? "slowing_down" : "speeding_up",
							fileSize: file?.size,
							outputSize: blob.size,
							retried: !!retryType,
							wasHidden: tab.wasHidden,
							recorderType: selectedMimeType,
							speedFactor: selectedSpeed,
							picker: choiceRef.current.picker,
						});

						videoRef.current = null;
						mediaRecorderRef.current = null;
						resolveOnce();
					};

					video.playbackRate = selectedSpeed;

					const finishProcessing = () => {
						if (settled || flushing) return;
						if (recorder.state === "paused") {
							try {
								recorder.resume();
							} catch {
								resumeFailed();
								return;
							}
						}
						flushing = true;
						video.onended = null;
						if (safetyTimeout !== undefined) clearTimeout(safetyTimeout);
						if (endDelayTimeout !== undefined) clearTimeout(endDelayTimeout);
						if (animationFrameId !== undefined)
							cancelAnimationFrame(animationFrameId);
						setProgress(100);
						if (recorder.state !== "recording") return;
						const drawLast = () => {
							if (settled || stopping) return;
							if (video.readyState >= 2)
								ctx.drawImage(video, 0, 0, canvas.width, canvas.height);
							animationFrameId = requestAnimationFrame(drawLast);
						};
						drawLast();
						endDelayTimeout = setTimeout(stopAfterChunk, 1000);
						try {
							recorder.requestData();
						} catch {
							stopAfterChunk();
						}
					};

					const totalDuration = duration / selectedSpeed;
					let stuckCounter = 0;
					let lastFrameTime = 0;

					const renderFrame = () => {
						if (settled || flushing || recorder.state === "paused") return;
						if (video.readyState >= 2) {
							const currentTime = video.currentTime;
							const currentProgress = (currentTime / duration) * 100;

							if (currentTime !== lastFrameTime) {
								ctx.drawImage(video, 0, 0, canvas.width, canvas.height);
								lastFrameTime = currentTime;
								stuckCounter = 0;
							} else {
								stuckCounter++;
								if (stuckCounter > 180 && currentProgress > 95) {
									console.log(
										"Progress appears to be stuck, forcing completion",
									);
									finishProcessing();
									return;
								}
							}

							setProgress(Math.min(Math.round(currentProgress), 99));
						}

						if (video.ended || stuckCounter > 300) {
							finishProcessing();
						} else {
							animationFrameId = requestAnimationFrame(renderFrame);
						}
					};

					const stopRecorder = () => {
						recorder.onstart = null;
						recorder.onerror = null;
						recorder.ondataavailable = null;
						recorder.onstop = null;
						if (recorder.state !== "inactive") recorder.stop();
					};
					const discardRecording = (err: unknown) => {
						if (settled) return;
						if (safetyTimeout !== undefined) {
							clearTimeout(safetyTimeout);
						}
						if (endDelayTimeout !== undefined) {
							clearTimeout(endDelayTimeout);
						}
						if (animationFrameId !== undefined) {
							cancelAnimationFrame(animationFrameId);
						}
						stopRecorder();
						for (const track of stream.getTracks?.() ?? []) {
							track.stop?.();
						}

						mediaRecorderRef.current = null;
						recordedChunksRef.current = [];
						rejectOnce(err);
					};
					cancelProcessingRef.current = () =>
						discardRecording(
							new DOMException("Processing cancelled", "AbortError"),
						);
					const onError = (event: Event) => {
						const stage = stopping
							? "stop"
							: flushing
								? "flush"
								: video.ended
									? "ended"
									: "record";
						discardRecording(recordingFailure(stage, event));
					};
					video.onerror = () => discardRecording(new VideoLoadError(video));

					let remaining = totalDuration * 1000 + 5000;
					let deadline = 0;
					let generation = 0;
					const resumeFailed = () =>
						discardRecording(recordingFailure("resume"));
					const onEnded = () => {
						if (settled || flushing || endDelayTimeout !== undefined) return;
						generation++;
						clearTimeout(safetyTimeout);
						endDelayTimeout = setTimeout(finishProcessing, 500);
					};
					video.onended = onEnded;
					const runTimer = () => {
						deadline = performance.now() + remaining;
						safetyTimeout = setTimeout(() => {
							if (recorder.state === "recording") finishProcessing();
						}, remaining);
					};

					const startRecording = () => {
						mediaRecorderRef.current = recorder;
						recorder.onstart = onStart;
						recorder.ondataavailable = onData;
						recorder.onstop = onStop;
						recorder.onerror = onError;
						recorder.start(1000);
					};
					const play = async (resuming: boolean) => {
						const current = ++generation;
						const stale = () => settled || flushing || current !== generation;
						try {
							if (resuming) {
								clearTimeout(safetyTimeout);
								safetyTimeout = setTimeout(resumeFailed, 4000);
								if (audioContext && audioContext.state !== "running")
									await startToolAudio(audioContext, signal);
								if (stale()) return;
							}
							if (recorder.state === "paused") {
								if (video.readyState >= 2)
									ctx.drawImage(video, 0, 0, canvas.width, canvas.height);
								recorder.resume();
							} else {
								startRecording();
							}
							await video.play();
							if (stale()) return;
							if (resuming) {
								clearTimeout(safetyTimeout);
								runTimer();
							}
							animationFrameId = requestAnimationFrame(renderFrame);
						} catch (error) {
							if (stale()) return;
							if (resuming) resumeFailed();
							else discardRecording(error);
						}
					};

					onVisibilityChange = () => {
						if (
							settled ||
							flushing ||
							(recorder.state === "inactive" && recorderStarted)
						)
							return;
						if (video.ended) {
							if (!document.hidden) onEnded();
							return;
						}
						if (!document.hidden) {
							if (recorder.state !== "recording") void play(true);
							return;
						}
						if (isSafari && hasAudio) {
							discardRecording(recordingFailure("hidden"));
							return;
						}
						generation++;
						clearTimeout(safetyTimeout);
						if (deadline) remaining = Math.max(0, deadline - performance.now());
						deadline = 0;
						if (animationFrameId !== undefined)
							cancelAnimationFrame(animationFrameId);
						try {
							if (recorder.state === "recording") {
								if (recorderStarted) {
									recorder.pause();
								} else {
									// Pausing before the start event can produce a corrupt MP4 in Chrome.
									stopRecorder();
									recorder = createRecorder();
									video.currentTime = start;
								}
							}
							video.pause();
						} catch {
							resumeFailed();
						}
					};
					if (document.hidden) onVisibilityChange();
					else {
						runTimer();
						void play(false);
					}
				} catch (err) {
					if (settled) return;
					const recorder = mediaRecorderRef.current;
					if (recorder) {
						recorder.ondataavailable = null;
						recorder.onstop = null;
						recorder.onerror = null;
						if (recorder.state !== "inactive") recorder.stop();
						mediaRecorderRef.current = null;
					}
					if (activeStream) {
						for (const track of activeStream.getTracks?.() ?? []) {
							track.stop?.();
						}
					}

					rejectOnce(err);
				}
			};

			video.onerror = () => {
				rejectOnce(new VideoLoadError(video));
			};
		});
	};

	const handleDownload = () => {
		if (!outputUrl || !file) return;

		const dotIndex = file.name.lastIndexOf(".");
		const baseName =
			dotIndex !== -1 ? file.name.substring(0, dotIndex) : file.name;

		const chunks = recordedChunksRef.current;
		let extension = "webm";

		if (chunks.length > 0) {
			const firstChunk = chunks[0];
			if (firstChunk) {
				const type = firstChunk.type;
				if (type.includes("mp4")) {
					extension = "mp4";
				} else if (type.includes("webm")) {
					extension = "webm";
				} else if (type.includes("quicktime") || type.includes("mov")) {
					extension = "mov";
				}
			}
		} else {
			if (selectedMimeType.includes("mp4")) {
				extension = "mp4";
			} else if (selectedMimeType.includes("webm")) {
				extension = "webm";
			} else if (
				selectedMimeType.includes("quicktime") ||
				selectedMimeType.includes("mov")
			) {
				extension = "mov";
			}
		}

		const downloadFileName = `${baseName}_${selectedSpeed}x.${extension}`;

		trackEvent("speed_controller_download_clicked", {
			speedFactor: selectedSpeed,
		});

		const link = document.createElement("a");
		link.href = outputUrl;
		link.download = downloadFileName;
		link.click();
	};

	const resetController = () => {
		durationReadRef.current?.abort();
		cancelProcessingRef.current?.();

		if (outputUrl) {
			URL.revokeObjectURL(outputUrl);
		}

		if (
			mediaRecorderRef.current &&
			mediaRecorderRef.current.state !== "inactive"
		) {
			mediaRecorderRef.current.ondataavailable = null;
			mediaRecorderRef.current.onstop = null;
			mediaRecorderRef.current.stop();
			mediaRecorderRef.current = null;
		}

		if (videoRef.current) {
			videoRef.current.pause();
			videoRef.current.src = "";
			videoRef.current = null;
		}

		setFile(null);
		setOutputUrl(null);
		setProgress(0);
		setError(null);
		setVideoInfo(null);
		recordedChunksRef.current = [];

		trackEvent("speed_controller_reset");

		if (fileInputRef.current) {
			fileInputRef.current.value = "";
		}
	};

	const getEstimatedOutputDuration = () => {
		if (!videoInfo?.duration) return null;
		const estimatedDuration =
			(videoInfo.duration - (videoInfo.start ?? 0)) / selectedSpeed;
		return formatClock(estimatedDuration);
	};

	useEffect(() => {
		const isSafariBrowser = /^((?!chrome|android).)*safari/i.test(
			navigator.userAgent,
		);
		setIsSafari(isSafariBrowser);
	}, []);

	return (
		<div className="w-full">
			<h2 className="text-2xl font-semibold text-center mb-6">
				{selectedSpeed < 1 ? "Slow Down" : "Speed Up"} Your Video
			</h2>

			<div className="mb-6">
				<label className="block text-sm font-medium text-gray-700 mb-2">
					Select Speed
				</label>
				<div className="flex flex-wrap gap-2 justify-center">
					{SPEED_OPTIONS.map((option) => (
						<button
							key={option.value}
							disabled={isProcessing}
							onClick={() => {
								if (option.value === selectedSpeed) return;
								setSelectedSpeed(option.value);
								if (outputUrl) {
									URL.revokeObjectURL(outputUrl);
									setOutputUrl(null);
								}
							}}
							className={`px-3 py-2 rounded-md text-sm font-medium transition-colors ${
								selectedSpeed === option.value
									? "bg-blue-600 text-white"
									: "bg-gray-200 text-gray-800 hover:bg-gray-300"
							}`}
						>
							{option.label}
						</button>
					))}
				</div>
			</div>

			<div
				className={`border-2 border-dashed rounded-lg p-8 mb-6 flex flex-col items-center justify-center cursor-pointer transition-colors ${
					isDragging
						? "border-blue-500 bg-blue-50"
						: "border-gray-300 hover:border-blue-400"
				}`}
				onDragOver={handleDragOver}
				onDragLeave={handleDragLeave}
				onDrop={handleDrop}
				onClick={() => fileInputRef.current?.click()}
				style={{ minHeight: "200px" }}
			>
				<input
					type="file"
					accept="video/*"
					className="hidden"
					onChange={(e) => handleFileChange(e, "photos")}
					disabled={isProcessing}
					ref={fileInputRef}
				/>

				<div className="text-center">
					{!file ? (
						<>
							<svg
								className="mx-auto h-12 w-12 text-gray-400 mb-3"
								fill="none"
								viewBox="0 0 24 24"
								stroke="currentColor"
							>
								<path
									strokeLinecap="round"
									strokeLinejoin="round"
									strokeWidth={2}
									d="M7 16a4 4 0 01-.88-7.903A5 5 0 1115.9 6L16 6a5 5 0 011 9.9M15 13l-3-3m0 0l-3 3m3-3v12"
								/>
							</svg>
							<p className="text-lg font-medium text-gray-700">
								Drag and drop your video file here
							</p>
							<p className="text-sm text-gray-500 mt-1">
								or click to browse (max 500MB)
							</p>
						</>
					) : (
						<>
							<svg
								className="mx-auto h-12 w-12 text-green-500 mb-3"
								fill="none"
								viewBox="0 0 24 24"
								stroke="currentColor"
							>
								<path
									strokeLinecap="round"
									strokeLinejoin="round"
									strokeWidth={2}
									d="M5 13l4 4L19 7"
								/>
							</svg>
							<p className="text-lg font-medium text-gray-700">{file.name}</p>
							<p className="text-sm text-gray-500 mt-1">
								{(file.size / (1024 * 1024)).toFixed(2)} MB
							</p>
							{videoInfo && (
								<div className="mt-3 text-sm text-gray-600">
									{videoInfo.duration !== null && (
										<p>Duration: {formatClock(videoInfo.duration)}</p>
									)}
									<p>Resolution: {videoInfo.dimensions}</p>
									{videoInfo.duration !== null && (
										<p className="mt-2 font-medium">
											Estimated output duration: {getEstimatedOutputDuration()}
										</p>
									)}
								</div>
							)}
						</>
					)}
				</div>
			</div>

			{error && (
				<div className="mb-6 p-4 bg-red-50 border border-red-200 rounded-lg text-red-600">
					{error}
					{offerFiles && (
						<>
							<input
								type="file"
								className="hidden"
								onChange={(e) => handleFileChange(e, "files")}
								ref={filesInputRef}
							/>
							<Button
								variant="white"
								onClick={() => {
									const input = filesInputRef.current;
									if (!input) return;
									input.value = "";
									input.click();
								}}
								className="mt-3 w-full"
							>
								Choose from files
							</Button>
						</>
					)}
				</div>
			)}

			{isProcessing && (
				<div className="mb-6">
					<p className="text-center text-gray-700 mb-2">
						Processing... {progress}%
					</p>
					<div className="w-full bg-gray-200 rounded-full h-2">
						<div
							className="bg-blue-600 h-2 rounded-full transition-all"
							style={{ width: `${progress}%` }}
						></div>
					</div>
					<p className="mt-2 text-center text-sm text-gray-500">
						Keep this tab open until it's done.
					</p>
				</div>
			)}

			{outputUrl && (
				<div className="mb-6 p-5 bg-green-50 border border-green-200 rounded-lg">
					<p className="text-green-700 font-medium mb-3">
						Video {selectedSpeed < 1 ? "slowed down" : "sped up"} successfully!
					</p>
					<video
						ref={videoPreviewRef}
						src={outputUrl}
						controls
						className="w-full rounded-lg mb-4 bg-black"
						style={{ maxHeight: "400px" }}
					></video>
					<div className="flex flex-col sm:flex-row space-y-3 sm:space-y-0 sm:space-x-3">
						<Button
							variant="primary"
							onClick={handleDownload}
							className="w-full"
						>
							Download {selectedSpeed}x Video
						</Button>
					</div>
				</div>
			)}

			<div className="flex flex-col sm:flex-row space-y-3 sm:space-y-0 sm:space-x-3">
				{file && !isProcessing && !outputUrl && (
					<Button
						variant="primary"
						onClick={processVideo}
						disabled={isProcessing}
						className="w-full"
					>
						{selectedSpeed < 1 ? "Slow Down" : "Speed Up"} Video (
						{selectedSpeed}x)
					</Button>
				)}

				{(file || outputUrl) && (
					<Button
						variant="white"
						onClick={resetController}
						disabled={isProcessing}
						className="w-full"
					>
						{outputUrl ? "Process Another Video" : "Reset"}
					</Button>
				)}
			</div>

			<div className="mt-8 pt-6 border-t border-gray-200 text-sm text-gray-500 text-center">
				<p>
					This tool works entirely in your browser. Your videos are never
					uploaded to any server.
				</p>
				<p className="mt-1">
					Powered by modern browser APIs like MediaRecorder and Canvas for
					efficient video processing.
				</p>
				{isSafari && (
					<div className="mt-3 p-3 bg-yellow-50 border border-yellow-200 rounded-md text-yellow-700">
						<p>
							<strong>Safari Compatibility Notice:</strong> Safari has limited
							support for some video processing features. For best results,
							consider using Chrome or Firefox.
						</p>
					</div>
				)}
			</div>
		</div>
	);
};
