"use client";

import { Button } from "@cap/ui";
import { useEffect, useRef, useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import { resolveMediaDuration } from "@/lib/media-duration";
import { formatClock } from "@/lib/player-time";
import { recordTrim, TrimError, TrimRecordingError } from "@/lib/record-trim";
import {
	audioCaptureError,
	needsAudioTrack,
	startToolAudio,
} from "@/lib/tool-audio";
import { trimBrowser } from "@/lib/trim-browser";
import type { Clock, Decline } from "@/lib/trim-video";
import { waitForVideoEvent } from "@/lib/wait-for-video-event";

const SUPPORTED_VIDEO_FORMATS = ["mp4", "webm", "mov", "avi", "mkv"];

const DIRECT_TRIM_ENABLED = true;

type Attempt = {
	path: "direct" | "recorder";
	reason?: Decline | "browser" | "disabled" | "load" | "unavailable" | "retry";
	clock?: Clock;
	wasHidden: boolean;
};

async function loadCutter(signal: AbortSignal) {
	signal.throwIfAborted();
	let timeout: ReturnType<typeof setTimeout>;
	let cancel: (() => void) | undefined;
	const deadline = new Promise<never>((_, reject) => {
		const stop = () => reject(signal.reason ?? Error("Loading timed out"));
		signal.addEventListener("abort", stop, { once: true });
		timeout = setTimeout(stop, 30000);
		cancel = () => {
			clearTimeout(timeout);
			signal.removeEventListener("abort", stop);
		};
	});
	try {
		return await Promise.race([import("@/lib/trim-video"), deadline]);
	} finally {
		cancel?.();
	}
}

export const TrimmingTool = () => {
	const [fileState, setFileState] = useState<{
		file: File | null;
		isLoading: boolean;
		videoSrc: string | null;
		error: string | null;
	}>({
		file: null,
		isLoading: false,
		videoSrc: null,
		error: null,
	});

	const [videoState, setVideoState] = useState<{
		info: { duration: number; dimensions: string } | null;
		currentTime: number;
		isSafari: boolean;
	}>({
		info: null,
		currentTime: 0,
		isSafari: false,
	});

	const [trimState, setTrimState] = useState<{
		startTime: number;
		endTime: number;
	}>({
		startTime: 0,
		endTime: 0,
	});

	const [processingState, setProcessingState] = useState<{
		isProcessing: boolean;
		progress: number;
		outputUrl: string | null;
		outputType: "webm" | "mp4" | null;
	}>({
		isProcessing: false,
		progress: 0,
		outputUrl: null,
		outputType: null,
	});

	const [longer, setLonger] = useState(false);
	const [retryRecorder, setRetryRecorder] = useState(false);

	const [isDragging, setIsDragging] = useState(false);

	const fileInputRef = useRef<HTMLInputElement>(null);
	const videoPreviewRef = useRef<HTMLVideoElement>(null);
	const outputVideoRef = useRef<HTMLVideoElement | null>(null);
	const trimRef = useRef<AbortController | null>(null);
	const [previewKey, setPreviewKey] = useState(0);
	const retryRate = useRef<number | null>(null);
	const previewAudioRef = useRef<{
		video: HTMLVideoElement;
		context: AudioContext;
		destination: MediaStreamAudioDestinationNode;
		speakers: GainNode;
	} | null>(null);
	const durationReadRef = useRef<AbortController | null>(null);

	const isVideoFile = (file: File): boolean => {
		return (
			file.type.startsWith("video/") ||
			SUPPORTED_VIDEO_FORMATS.some((format) =>
				file.name.toLowerCase().endsWith(`.${format}`),
			)
		);
	};

	const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		const selectedFile = e.target.files?.[0];
		if (selectedFile) {
			processFile(selectedFile);
		}
	};

	const cleanupResources = () => {
		durationReadRef.current?.abort();
		retryRate.current = null;
		setRetryRecorder(false);
		trimRef.current?.abort();
		trimRef.current = null;
		setProcessingState((prev) => ({ ...prev, isProcessing: false }));
		if (fileState.videoSrc) {
			URL.revokeObjectURL(fileState.videoSrc);
		}

		setFileState((prev) => ({
			...prev,
			videoSrc: null,
			error: null,
		}));

		setVideoState((prev) => ({
			...prev,
			info: null,
			currentTime: 0,
		}));

		setTrimState({
			startTime: 0,
			endTime: 0,
		});
	};

	const processFile = (selectedFile: File) => {
		cleanupResources();

		setFileState((prev) => ({
			...prev,
			isLoading: true,
			error: null,
		}));

		if (!isVideoFile(selectedFile)) {
			setFileState((prev) => ({
				...prev,
				isLoading: false,
				error: "Please select a valid video file.",
			}));
			trackEvent("trimming_tool_invalid_file_type", {
				fileType: selectedFile.type,
			});
			return;
		}

		if (selectedFile.size > 500 * 1024 * 1024) {
			setFileState((prev) => ({
				...prev,
				isLoading: false,
				error: "File size exceeds 500MB limit.",
			}));
			trackEvent("trimming_tool_file_too_large", {
				fileSizeMB: Math.round(selectedFile.size / 1_000_000),
			});
			return;
		}

		setFileState((prev) => ({
			...prev,
			file: selectedFile,
		}));

		try {
			const objectUrl = URL.createObjectURL(selectedFile);

			setTimeout(() => {
				setFileState((prev) => ({
					...prev,
					videoSrc: objectUrl,
				}));

				trackEvent("trimming_tool_file_selected", {
					fileSizeMB: Math.round(selectedFile.size / 1_000_000),
					fileType: selectedFile.type,
				});
			}, 10);
		} catch (err) {
			console.error("Error creating object URL:", err);
			setFileState((prev) => ({
				...prev,
				isLoading: false,
				error: "Could not load video file. Please try a different file.",
			}));
		}
	};

	const handleDragOver = (e: React.DragEvent) => {
		e.preventDefault();
		e.stopPropagation();
		setIsDragging(true);
	};

	const handleDragLeave = (e: React.DragEvent) => {
		e.preventDefault();
		e.stopPropagation();
		setIsDragging(false);
	};

	const handleDrop = (e: React.DragEvent) => {
		e.preventDefault();
		e.stopPropagation();
		setIsDragging(false);

		if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
			const droppedFile = e.dataTransfer.files[0];
			if (droppedFile) {
				processFile(droppedFile);
			}
		} else {
			console.error("No file found in drop event");
			setFileState((prev) => ({
				...prev,
				error: "No file was received. Please try again.",
			}));
		}
	};

	const handleTimeUpdate = () => {
		if (videoPreviewRef.current) {
			setVideoState((prev) => ({
				...prev,
				currentTime: videoPreviewRef.current?.currentTime ?? 0,
			}));
		}
	};

	const handleVideoLoaded = async () => {
		if (videoPreviewRef.current) {
			const video = videoPreviewRef.current;

			if (videoState.info) {
				if (retryRate.current !== null) {
					video.playbackRate = retryRate.current;
					retryRate.current = null;
				}
				video.currentTime = trimState.startTime;
				return;
			}

			durationReadRef.current?.abort();
			const controller = new AbortController();
			const { signal } = controller;
			durationReadRef.current = controller;

			const duration = await resolveMediaDuration(video, { signal }).catch(
				() => null,
			);
			if (signal.aborted) return;
			if (duration === null) {
				URL.revokeObjectURL(video.src);
				video.removeAttribute("src");
				video.load();
				setFileState((prev) => ({
					...prev,
					file: null,
					videoSrc: null,
					isLoading: false,
					error:
						prev.error ??
						"Could not read the video's length. Please try a different file.",
				}));
				return;
			}

			const dimensions = `${video.videoWidth}x${video.videoHeight}`;

			setVideoState((prev) => ({
				...prev,
				info: { duration, dimensions },
			}));

			setTrimState((prev) => ({
				...prev,
				endTime: duration,
			}));

			setFileState((prev) => ({
				...prev,
				isLoading: false,
			}));
		} else {
			console.error("Video reference is null in handleVideoLoaded");
		}
	};

	const handleVideoError = () => {
		const video = videoPreviewRef.current;
		console.error("Video error:", video?.error);

		let errorMsg =
			"Failed to load video. Please try a different file or format.";
		if (video?.error) {
			switch (video.error.code) {
				case MediaError.MEDIA_ERR_ABORTED:
					errorMsg = "Video loading aborted.";
					break;
				case MediaError.MEDIA_ERR_NETWORK:
					errorMsg = "Network error while loading video.";
					break;
				case MediaError.MEDIA_ERR_DECODE:
					errorMsg = "Video format not supported or corrupted.";
					break;
				case MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED:
					errorMsg = "Video format not supported by your browser.";
					break;
			}
		}

		setFileState((prev) => ({
			...prev,
			error: errorMsg,
			isLoading: false,
		}));
	};

	const trimVideo = async () => {
		if (!fileState.file || !videoState.info || trimRef.current) return;
		const started = performance.now();
		const seconds = Math.round(trimState.endTime - trimState.startTime);
		const fileSizeMB = Math.round(fileState.file.size / 1_000_000);
		setLonger(false);
		setRetryRecorder(false);

		setProcessingState((prev) => ({
			...prev,
			isProcessing: true,
			progress: 0,
		}));

		setFileState((prev) => ({
			...prev,
			error: null,
		}));

		trackEvent("trimming_tool_trim_started", {
			cutSeconds: seconds,
			fileSizeMB,
		});

		const controller = new AbortController();
		trimRef.current = controller;
		window.addEventListener("pagehide", () => controller.abort(), {
			signal: controller.signal,
		});
		const tab: Attempt = { wasHidden: document.hidden, path: "recorder" };
		const details = () => ({
			...tab,
			cutSeconds: seconds,
			fileSizeMB,
			elapsedSeconds: Math.round((performance.now() - started) / 1000),
		});
		document.addEventListener(
			"visibilitychange",
			() => {
				if (document.hidden) tab.wasHidden = true;
			},
			{ signal: controller.signal },
		);
		try {
			const { blob, type: outputType } = await processTrim(
				controller.signal,
				tab,
			);
			if (controller.signal.aborted) return;
			const outputUrl = URL.createObjectURL(blob);

			setProcessingState((prev) => ({
				...prev,
				progress: 100,
				outputUrl,
				outputType,
			}));
			trackEvent("trimming_tool_trim_completed", {
				...details(),
				outputType,
				outputSizeMB: Math.round(blob.size / 1_000_000),
			});
		} catch (err: unknown) {
			if (controller.signal.aborted) return;
			if (
				videoState.isSafari &&
				tab.path === "recorder" &&
				tab.reason &&
				tab.reason !== "retry" &&
				err instanceof DOMException &&
				err.name === "NotAllowedError"
			) {
				setRetryRecorder(true);
				trackEvent("trimming_tool_click_needed", details());
				return;
			}

			const message =
				err instanceof Error
					? err.message
					: typeof err === "string"
						? err
						: "Unknown error occurred during processing";
			const errorMessage = `Trimming failed: ${message}`;
			setFileState((prev) => ({
				...prev,
				error: errorMessage,
			}));

			trackEvent("trimming_tool_trim_failed", {
				...details(),
				error:
					err instanceof TrimError
						? err.reason
						: err instanceof DOMException && err.name === "NotAllowedError"
							? "playback"
							: "other",
				...(err instanceof TrimRecordingError && {
					recorderErrorName: err.recorderErrorName ?? "unknown",
				}),
			});
		} finally {
			if (trimRef.current === controller) {
				trimRef.current = null;
				controller.abort();
				setProcessingState((prev) => ({
					...prev,
					isProcessing: false,
				}));
			}
		}
	};

	const processTrim = async (signal: AbortSignal, tab: Attempt) => {
		if (!videoPreviewRef.current || !fileState.file) {
			throw new TrimError("load", "Video not loaded");
		}

		const video = videoPreviewRef.current;
		video.pause();
		const preview = previewAudioRef.current;
		let context: AudioContext | undefined;
		try {
			context =
				preview?.video === video
					? preview.context
					: new (
							window.AudioContext ||
							(window as Window & { webkitAudioContext?: typeof AudioContext })
								.webkitAudioContext
						)();
		} catch {
			context = undefined;
		}
		const ready =
			context &&
			startToolAudio(context, signal).then(
				() => true,
				() => false,
			);
		signal.addEventListener(
			"abort",
			() => {
				if (context && previewAudioRef.current?.context !== context)
					void context.close();
			},
			{ once: true },
		);
		let base = 0;
		const progress = (share: number) => {
			if (signal.aborted) return;
			const value = Math.min(99, Math.floor(base + (100 - base) * share));
			setProcessingState((prev) => ({
				...prev,
				progress: Math.max(value, prev.progress),
			}));
		};
		if (!DIRECT_TRIM_ENABLED) tab.reason = "disabled";
		else if (!trimBrowser(navigator)) tab.reason = "browser";
		else if (retryRecorder) tab.reason = "retry";
		else if (
			typeof VideoEncoder === "undefined" &&
			typeof AudioEncoder === "undefined"
		)
			tab.reason = "unavailable";
		else {
			tab.path = "direct";
			const before = performance.now();
			let processed = 0;
			const waiting = setTimeout(() => {
				if (!signal.aborted) setLonger(true);
			}, 20000);
			try {
				const { trimVideo } = await loadCutter(signal);
				signal.throwIfAborted();
				const result = await trimVideo(
					fileState.file,
					trimState.startTime,
					trimState.endTime,
					{
						previewDuration: video.duration,
						signal,
						onProgress(value) {
							if (signal.aborted) return;
							processed = Math.max(
								processed,
								Math.min(95, Math.floor(value * 95)),
							);
							progress(processed / 100);
							const elapsed = performance.now() - before;
							if (elapsed >= 1000 && elapsed > value * 20000) setLonger(true);
						},
					},
				);
				signal.throwIfAborted();
				if ("blob" in result) {
					return result;
				}
				tab.reason = result.decline;
				if (result.decline === "clock") tab.clock = result.clock;
			} catch {
				signal.throwIfAborted();
				tab.reason = "load";
			} finally {
				clearTimeout(waiting);
			}
			tab.path = "recorder";
			base = processed;
		}
		if (trimState.endTime - trimState.startTime > 20) setLonger(true);
		const loadError = new TrimError(
			"load",
			"Could not load the video. Try again.",
		);
		let hasAudio: boolean;
		let clearDeadline: (() => void) | undefined;
		const deadline = new Promise<never>((_, reject) => {
			let timer: ReturnType<typeof setTimeout> | undefined;
			const reset = () => {
				clearTimeout(timer);
				if (signal.aborted) reject(signal.reason);
				else if (!document.hidden)
					timer = setTimeout(() => reject(loadError), 20000);
			};
			document.addEventListener("visibilitychange", reset, { signal });
			signal.addEventListener("abort", reset, { once: true });
			reset();
			clearDeadline = () => {
				clearTimeout(timer);
				document.removeEventListener("visibilitychange", reset);
				signal.removeEventListener("abort", reset);
			};
		});
		try {
			[hasAudio] = await Promise.race([
				Promise.all([
					needsAudioTrack(fileState.file),
					video.readyState < HTMLMediaElement.HAVE_METADATA
						? waitForVideoEvent(
								video,
								"loadedmetadata",
								() => undefined,
								signal,
							)
						: undefined,
				]),
				deadline,
			]);
		} catch {
			throw loadError;
		} finally {
			clearDeadline?.();
		}
		signal.throwIfAborted();
		if (!hasAudio && (!video.videoWidth || !video.videoHeight)) {
			throw loadError;
		}
		const canvas = document.createElement("canvas");
		canvas.width = video.videoWidth;
		canvas.height = video.videoHeight;
		const ctx = canvas.getContext("2d", { alpha: false });

		if (!ctx) {
			throw new TrimError("canvas", "Failed to create canvas context");
		}

		let inputFormat = "video/webm";
		if (fileState.file.type) {
			inputFormat = fileState.file.type;
		} else if (fileState.file.name) {
			const extension = fileState.file.name.split(".").pop()?.toLowerCase();
			if (extension === "mp4") inputFormat = "video/mp4";
			else if (extension === "webm") inputFormat = "video/webm";
			else if (extension === "mov") inputFormat = "video/quicktime";
		}

		let mimeTypes: string[] = [];
		if (inputFormat.includes("mp4")) {
			mimeTypes = [
				"video/mp4",
				"video/webm;codecs=vp9,opus",
				"video/webm;codecs=vp8,opus",
				"video/webm;codecs=vp9",
				"video/webm;codecs=vp8",
				"video/webm",
			];
		} else {
			mimeTypes = [
				"video/webm;codecs=vp9,opus",
				"video/webm;codecs=vp8,opus",
				"video/webm;codecs=vp9",
				"video/webm;codecs=vp8",
				"video/webm",
				"video/mp4",
			];
		}

		let selectedMimeType = "";
		for (const type of mimeTypes) {
			if (MediaRecorder.isTypeSupported(type)) {
				selectedMimeType = type;
				break;
			}
		}

		if (!selectedMimeType) {
			throw new TrimError(
				"format",
				"None of the media formats are supported by this browser",
			);
		}

		let includeAudio = true;
		const supportsAudio = MediaRecorder.isTypeSupported(
			selectedMimeType +
				(selectedMimeType.includes("codecs=") ? ",opus" : ";codecs=opus"),
		);

		if (!supportsAudio) {
			console.warn(
				`Selected MIME type does not support audio: ${selectedMimeType}`,
			);
			includeAudio = false;
		}

		let tracks: MediaStreamTrack[] = [];
		let audio: AudioContext | undefined;
		let speakers: GainNode | undefined;

		if (includeAudio && hasAudio) {
			if (!context || !(await ready))
				throw new TrimError("audio", audioCaptureError);
			signal.throwIfAborted();
			// A video may be connected to a MediaElementAudioSourceNode only once.
			let previewAudio = previewAudioRef.current;
			if (previewAudio?.video !== video) {
				const source = context.createMediaElementSource(video);
				const destination = context.createMediaStreamDestination();
				const speakers = context.createGain();
				source.connect(destination);
				source.connect(speakers);
				speakers.connect(context.destination);
				previewAudio = { video, destination, speakers, context };
				previewAudioRef.current = previewAudio;
			}
			tracks = previewAudio.destination.stream.getAudioTracks();
			if (!tracks.length) throw new TrimError("audio", audioCaptureError);
			audio = previewAudio.context;
			speakers = previewAudio.speakers;
		}
		const stream = canvas.captureStream(60);
		for (const track of tracks) stream.addTrack(track);

		const { volume, muted } = video;
		if (speakers) {
			// The element's volume also sets the recorded level, so record at full
			// volume and keep the preview's level on the speakers.
			speakers.gain.value = muted ? 0 : volume;
			video.volume = 1;
			video.muted = false;
		}

		const chunks = await recordTrim({
			isSafari: videoState.isSafari,
			video,
			ctx,
			stream,
			mimeType: audio
				? selectedMimeType
				: selectedMimeType.replace(",opus", ""),
			...trimState,
			audio,
			onHiddenWithAudio:
				videoState.isSafari && audio
					? (rate) => {
							// Safari can replay buffered sound from a discarded cut on the next seek.
							previewAudioRef.current = null;
							retryRate.current = rate;
							setPreviewKey((key) => key + 1);
						}
					: undefined,
			signal,
			progress: (value) => progress(value / 100),
		}).finally(() => {
			if (!speakers) return;
			video.volume = volume;
			video.muted = muted;
			speakers.gain.value = 1;
		});
		signal.throwIfAborted();
		return {
			blob: new Blob(chunks, { type: selectedMimeType.split(";")[0] }),
			type: selectedMimeType.includes("mp4")
				? ("mp4" as const)
				: ("webm" as const),
		};
	};

	const handleDownload = () => {
		const { outputType } = processingState;
		if (!processingState.outputUrl || !outputType || !fileState.file) return;

		const dotIndex = fileState.file.name.lastIndexOf(".");
		const baseName =
			dotIndex !== -1
				? fileState.file.name.substring(0, dotIndex)
				: fileState.file.name;

		const downloadFileName = `${baseName}_trimmed.${outputType}`;

		trackEvent("trimming_tool_download_clicked", {
			cutSeconds: Math.round(trimState.endTime - trimState.startTime),
			outputType,
		});

		const link = document.createElement("a");
		link.href = processingState.outputUrl;
		link.download = downloadFileName;
		link.click();
	};

	const resetTrimmer = () => {
		cleanupResources();

		if (processingState.outputUrl) {
			URL.revokeObjectURL(processingState.outputUrl);
		}

		setProcessingState({
			isProcessing: false,
			progress: 0,
			outputUrl: null,
			outputType: null,
		});

		setFileState((prev) => ({
			...prev,
			error: null,
		}));

		if (fileState.file) {
			const fileUrl = URL.createObjectURL(fileState.file);
			setFileState((prev) => ({
				...prev,
				videoSrc: fileUrl,
			}));
			if (videoPreviewRef.current) {
				videoPreviewRef.current.src = fileUrl;
			}
		}

		trackEvent("trimming_tool_reset");
	};

	const handleStartTimeChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		const newStartTime = parseFloat(e.target.value);
		if (newStartTime < trimState.endTime) {
			setTrimState((prev) => ({
				...prev,
				startTime: newStartTime,
			}));
			if (videoPreviewRef.current) {
				videoPreviewRef.current.currentTime = newStartTime;
			}
		}
	};

	const handleEndTimeChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		const newEndTime = parseFloat(e.target.value);
		if (newEndTime > trimState.startTime && videoState.info) {
			setTrimState((prev) => ({
				...prev,
				endTime: Math.min(newEndTime, videoState.info?.duration ?? 0),
			}));
		}
	};

	const seekToStartTime = () => {
		if (videoPreviewRef.current) {
			videoPreviewRef.current.currentTime = trimState.startTime;
		}
	};

	const seekToEndTime = () => {
		if (videoPreviewRef.current) {
			videoPreviewRef.current.currentTime = trimState.endTime;
		}
	};

	const setCurrentPositionAsStart = () => {
		if (videoPreviewRef.current && videoState.currentTime < trimState.endTime) {
			const currentTime = videoPreviewRef.current.currentTime ?? 0;
			setTrimState((prev) => ({
				...prev,
				startTime: currentTime,
			}));
		}
	};

	const setCurrentPositionAsEnd = () => {
		if (
			videoPreviewRef.current &&
			videoState.currentTime > trimState.startTime
		) {
			const currentTime = videoPreviewRef.current.currentTime ?? 0;
			setTrimState((prev) => ({
				...prev,
				endTime: currentTime,
			}));
		}
	};

	useEffect(() => {
		const isSafariBrowser = /^((?!chrome|android).)*safari/i.test(
			navigator.userAgent,
		);
		setVideoState((prev) => ({
			...prev,
			isSafari: isSafariBrowser,
		}));

		const preventDefaults = (e: DragEvent) => {
			e.preventDefault();
			e.stopPropagation();
		};

		window.addEventListener("dragover", preventDefaults);
		window.addEventListener("drop", preventDefaults);

		return () => {
			window.removeEventListener("dragover", preventDefaults);
			window.removeEventListener("drop", preventDefaults);
		};
	}, []);

	const latestVideoSrcRef = useRef<string | null>(null);
	latestVideoSrcRef.current = fileState.videoSrc;

	useEffect(() => {
		return () => {
			durationReadRef.current?.abort();
			trimRef.current?.abort();
			if (latestVideoSrcRef.current) {
				URL.revokeObjectURL(latestVideoSrcRef.current);
			}
		};
	}, []);

	useEffect(() => {
		const outputUrl = processingState.outputUrl;
		return () => {
			if (outputUrl) {
				URL.revokeObjectURL(outputUrl);
			}
		};
	}, [processingState.outputUrl]);

	return (
		<div className="w-full">
			<h2 className="text-2xl font-semibold text-center mb-6">
				Trim Video Online
			</h2>

			<div
				className={
					!fileState.file || !fileState.videoSrc
						? "hidden"
						: "bg-black rounded-lg overflow-hidden mb-4"
				}
			>
				<video
					key={previewKey}
					ref={videoPreviewRef}
					src={fileState.videoSrc || undefined}
					controls={!processingState.isProcessing}
					disablePictureInPicture={processingState.isProcessing}
					className="w-full max-h-[500px]"
					onTimeUpdate={handleTimeUpdate}
					onLoadedMetadata={handleVideoLoaded}
					onError={handleVideoError}
					playsInline
					preload="metadata"
				></video>
			</div>

			{!fileState.file && (
				<div
					className={`border-2 border-dashed rounded-lg p-8 mb-6 flex flex-col items-center justify-center cursor-pointer transition-colors ${
						isDragging
							? "border-blue-500 bg-blue-50"
							: "border-gray-300 hover:border-blue-400"
					}`}
					onDragOver={handleDragOver}
					onDragLeave={handleDragLeave}
					onDrop={handleDrop}
					onDragEnter={handleDragOver}
					onClick={() => fileInputRef.current?.click()}
					style={{ minHeight: "200px" }}
					role="button"
					tabIndex={0}
					aria-label="Drop video here or click to select"
				>
					<input
						type="file"
						accept="video/*"
						className="hidden"
						onChange={handleFileChange}
						ref={fileInputRef}
					/>

					<div className="text-center">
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
						<p className="text-xs text-blue-600 mt-2">
							Supported formats: {SUPPORTED_VIDEO_FORMATS.join(", ")}
						</p>
					</div>
				</div>
			)}

			{fileState.isLoading && (
				<div className="mb-6 text-center p-4">
					<div className="animate-spin inline-block w-8 h-8 border-4 border-blue-600 border-t-transparent rounded-full mb-2"></div>
					<p className="text-gray-600">Loading video...</p>
				</div>
			)}

			{fileState.error && (
				<div className="mb-6 p-4 bg-red-50 border border-red-200 rounded-lg text-red-600">
					{fileState.error}
				</div>
			)}

			{fileState.file &&
				fileState.videoSrc &&
				!processingState.outputUrl &&
				!fileState.isLoading &&
				videoState.info && (
					<div className="mb-6">
						<div className="mb-4">
							<div className="flex items-center justify-between mb-2">
								<div className="text-sm font-medium text-gray-700">
									Current: {formatClock(videoState.currentTime)}
								</div>
								<div className="text-sm font-medium text-gray-700">
									Duration:{" "}
									{videoState.info
										? formatClock(videoState.info.duration)
										: "--:--"}
								</div>
							</div>

							<fieldset
								aria-label="Trim times"
								disabled={processingState.isProcessing}
								className="flex items-center space-x-4 mb-4 min-w-0 disabled:opacity-50"
							>
								<div className="flex-1">
									<label className="block text-sm font-medium text-gray-700 mb-1">
										Start Time: {formatClock(trimState.startTime)}
									</label>
									<div className="flex items-center space-x-2">
										<input
											type="range"
											min="0"
											max={videoState.info ? videoState.info.duration : 0}
											step="0.1"
											value={trimState.startTime}
											onChange={handleStartTimeChange}
											className="flex-1"
										/>
										<button
											onClick={seekToStartTime}
											className="p-1 bg-gray-200 rounded hover:bg-gray-300"
											title="Seek to start time"
										>
											<svg
												xmlns="http://www.w3.org/2000/svg"
												className="h-4 w-4"
												fill="none"
												viewBox="0 0 24 24"
												stroke="currentColor"
											>
												<path
													strokeLinecap="round"
													strokeLinejoin="round"
													strokeWidth={2}
													d="M15 19l-7-7 7-7"
												/>
											</svg>
										</button>
										<button
											onClick={setCurrentPositionAsStart}
											className="p-1 text-xs bg-blue-600 text-white rounded hover:bg-blue-700"
											title="Set current position as start"
										>
											Set
										</button>
									</div>
								</div>

								<div className="flex-1">
									<label className="block text-sm font-medium text-gray-700 mb-1">
										End Time: {formatClock(trimState.endTime)}
									</label>
									<div className="flex items-center space-x-2">
										<input
											type="range"
											min={trimState.startTime}
											max={videoState.info ? videoState.info.duration : 0}
											step="0.1"
											value={trimState.endTime}
											onChange={handleEndTimeChange}
											className="flex-1"
										/>
										<button
											onClick={seekToEndTime}
											className="p-1 bg-gray-200 rounded hover:bg-gray-300"
											title="Seek to end time"
										>
											<svg
												xmlns="http://www.w3.org/2000/svg"
												className="h-4 w-4"
												fill="none"
												viewBox="0 0 24 24"
												stroke="currentColor"
											>
												<path
													strokeLinecap="round"
													strokeLinejoin="round"
													strokeWidth={2}
													d="M9 5l7 7-7 7"
												/>
											</svg>
										</button>
										<button
											onClick={setCurrentPositionAsEnd}
											className="p-1 text-xs bg-blue-600 text-white rounded hover:bg-blue-700"
											title="Set current position as end"
										>
											Set
										</button>
									</div>
								</div>
							</fieldset>

							<div className="text-sm text-gray-600">
								<span className="font-medium">Selected segment:</span>{" "}
								{formatClock(trimState.startTime)} to{" "}
								{formatClock(trimState.endTime)} (
								{formatClock(trimState.endTime - trimState.startTime)} duration)
							</div>
						</div>

						<div className="mt-6 flex flex-col sm:flex-row space-y-3 sm:space-y-0 sm:space-x-3">
							<Button
								variant="primary"
								onClick={trimVideo}
								disabled={
									processingState.isProcessing ||
									trimState.startTime >= trimState.endTime
								}
								className="w-full"
							>
								{processingState.isProcessing
									? `Processing... ${processingState.progress}%`
									: "Trim Video"}
							</Button>
							<Button
								variant="white"
								onClick={() => {
									cleanupResources();
									setFileState((prev) => ({
										...prev,
										file: null,
									}));
								}}
								className="w-full"
							>
								Choose Different Video
							</Button>
						</div>
					</div>
				)}

			{retryRecorder && (
				<output className="block mb-4 text-center text-gray-700">
					Safari needs one more click. Click Trim Video again.
				</output>
			)}
			{processingState.isProcessing && (
				<div className="mb-6">
					<p className="text-center text-gray-700 mb-2">
						Trimming video... {processingState.progress}%
					</p>
					<div className="w-full bg-gray-200 rounded-full h-2">
						<div
							className="bg-blue-600 h-2 rounded-full transition-all"
							style={{ width: `${processingState.progress}%` }}
						></div>
					</div>
					<p className="mt-2 text-center text-sm text-gray-500">
						{longer && "This video takes a little longer. "}Keep this tab open
						until it's done.
					</p>
				</div>
			)}

			{processingState.outputUrl && (
				<div className="mb-6 p-5 bg-green-50 border border-green-200 rounded-lg">
					<p className="text-green-700 font-medium mb-3">
						Video trimmed successfully! (
						{processingState.outputType?.toUpperCase()})
					</p>
					<video
						ref={outputVideoRef}
						src={processingState.outputUrl}
						controls
						className="w-full rounded-lg mb-4 bg-black"
						style={{ maxHeight: "400px" }}
						playsInline
					></video>
					<div className="flex flex-col sm:flex-row space-y-3 sm:space-y-0 sm:space-x-3">
						<Button
							variant="primary"
							onClick={handleDownload}
							className="w-full"
						>
							Download Trimmed Video
						</Button>
						<Button variant="white" onClick={resetTrimmer} className="w-full">
							Trim Again
						</Button>
					</div>
				</div>
			)}

			<div className="mt-8 pt-6 border-t border-gray-200 text-sm text-gray-500 text-center">
				<p>
					This tool works entirely in your browser. Your videos are never
					uploaded to any server.
				</p>
				{videoState.isSafari && (
					<div className="mt-3 p-3 bg-yellow-50 border border-yellow-200 rounded-md text-yellow-700">
						<p>
							<strong>Safari Compatibility Notice:</strong> Safari has limited
							support for some video processing features. For best results,
							consider using Chrome or Firefox. Audio capture in particular may
							not work correctly in Safari.
						</p>
					</div>
				)}
			</div>
		</div>
	);
};
