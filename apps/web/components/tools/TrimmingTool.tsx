"use client";

import { Button } from "@cap/ui";
import { useEffect, useRef, useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import { resolveMediaDuration } from "@/lib/media-duration";
import { formatClock } from "@/lib/player-time";
import {
	audioCaptureError,
	needsAudioTrack,
	startToolAudio,
} from "@/lib/tool-audio";
import {
	detectVideoInputMimeType,
	recordingError,
	selectToolRecorderConfig,
} from "@/lib/tool-recorder-mime";

const SUPPORTED_VIDEO_FORMATS = ["mp4", "webm", "mov", "avi", "mkv"];

const trimCancelled = Symbol("trimCancelled");

export const TrimmingTool = () => {
	const [previewKey, setPreviewKey] = useState(0);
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
		info: { duration: number; dimensions: string; hasAudio: boolean } | null;
		currentTime: number;
		selectedMimeType: string;
		isSafari: boolean;
	}>({
		info: null,
		currentTime: 0,
		selectedMimeType: "",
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
	}>({
		isProcessing: false,
		progress: 0,
		outputUrl: null,
	});

	const [isDragging, setIsDragging] = useState(false);

	const fileInputRef = useRef<HTMLInputElement>(null);
	const videoPreviewRef = useRef<HTMLVideoElement>(null);
	const outputVideoRef = useRef<HTMLVideoElement | null>(null);
	const mediaRecorderRef = useRef<MediaRecorder | null>(null);
	const previewAudioRef = useRef<{
		video: HTMLVideoElement;
		destination: MediaStreamAudioDestinationNode;
		context: AudioContext;
	} | null>(null);
	const recordedChunksRef = useRef<Blob[]>([]);
	const durationReadRef = useRef<AbortController | null>(null);
	const cancelProcessingRef = useRef<(() => void) | null>(null);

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

	const disposePreviewAudio = () => {
		const previewAudio = previewAudioRef.current;
		if (!previewAudio) return;
		const audioCtx = previewAudio.context;
		if (audioCtx && typeof audioCtx.close === "function") {
			void audioCtx.close().catch(() => {});
		}
		for (const track of previewAudio.destination.stream.getAudioTracks?.() ??
			[]) {
			track.stop?.();
		}
		previewAudioRef.current = null;
	};

	const cleanupResources = () => {
		durationReadRef.current?.abort();
		cancelProcessingRef.current?.();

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
				fileSize: selectedFile.size,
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
					fileSize: selectedFile.size,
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

			const hasAudio = fileState.file
				? await needsAudioTrack(fileState.file)
				: true;
			if (signal.aborted) return;
			const dimensions = `${video.videoWidth}x${video.videoHeight}`;

			setVideoState((prev) => ({
				...prev,
				info: { duration, dimensions, hasAudio },
			}));

			setTrimState((prev) => ({
				...prev,
				endTime:
					prev.endTime > prev.startTime
						? Math.min(prev.endTime, duration)
						: duration,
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
		if (processingState.outputUrl) return;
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

		cleanupResources();
		setFileState((prev) => ({
			...prev,
			file: null,
			error: errorMsg,
			isLoading: false,
		}));
	};

	const trimVideo = async () => {
		if (!fileState.file || !videoState.info) return;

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
			fileSize: fileState.file.size,
			fileName: fileState.file.name,
			startTime: trimState.startTime,
			endTime: trimState.endTime,
			duration: trimState.endTime - trimState.startTime,
		});

		try {
			await processTrim(videoState.info.hasAudio);
		} catch (err: unknown) {
			if (err === trimCancelled) {
				return;
			}
			console.error("Detailed processing error:", err);

			let errorMessage = "Trimming failed: ";
			if (
				(err instanceof Error || err instanceof DOMException) &&
				err.message
			) {
				errorMessage += err.message;
			} else if (typeof err === "string") {
				errorMessage += err;
			} else {
				errorMessage += "Unknown error occurred during processing";
			}

			setFileState((prev) => ({
				...prev,
				error: errorMessage,
			}));

			trackEvent("trimming_tool_trim_failed", {
				fileSize: fileState.file.size,
				fileName: fileState.file.name,
				error:
					err instanceof Error || err instanceof DOMException
						? err.message
						: "Unknown error",
				startTime: trimState.startTime,
				endTime: trimState.endTime,
			});
		} finally {
			setProcessingState((prev) => ({
				...prev,
				isProcessing: false,
			}));
		}
	};

	const processTrim = async (hasAudio: boolean): Promise<void> => {
		return new Promise((resolve, reject) => {
			if (!videoPreviewRef.current || !fileState.file) {
				reject(new Error("Video not loaded"));
				return;
			}
			if (trimState.endTime <= trimState.startTime) {
				reject(new Error("End time must be after start time"));
				return;
			}

			let settled = false;
			let safetyTimeout: ReturnType<typeof setTimeout> | undefined;
			let rafId: number | undefined;
			let seekCleanup: (() => void) | null = null;
			let recorder: MediaRecorder | null = null;
			let stream: MediaStream | null = null;
			let ownedTracks: MediaStreamTrack[] = [];
			const video = videoPreviewRef.current;

			const stopOwnedTracks = () => {
				for (const track of ownedTracks) {
					track.stop?.();
				}
				ownedTracks = [];
			};

			const restorePreview = () => {
				disposePreviewAudio();
				setFileState((prev) => ({ ...prev, isLoading: true }));
				setPreviewKey((key) => key + 1);
			};
			const audioStart = new AbortController();
			const clearActiveHandles = () => {
				audioStart.abort();
				if (safetyTimeout !== undefined) {
					clearTimeout(safetyTimeout);
					safetyTimeout = undefined;
				}
				if (rafId !== undefined) {
					cancelAnimationFrame(rafId);
					rafId = undefined;
				}
				seekCleanup?.();
				seekCleanup = null;
				video.onended = null;
			};

			const rejectOnce = (error: unknown) => {
				if (settled) return;
				settled = true;
				cancelProcessingRef.current = null;
				clearActiveHandles();
				reject(error);
			};

			const resolveOnce = () => {
				if (settled) return;
				settled = true;
				cancelProcessingRef.current = null;
				clearActiveHandles();
				resolve();
			};

			const cancelTrim = (error: unknown = trimCancelled) => {
				if (settled) return;
				clearActiveHandles();
				if (recorder) {
					recorder.onerror = null;
					recorder.ondataavailable = null;
					recorder.onstop = null;
					if (recorder.state === "recording") {
						recorder.stop();
					}
					if (mediaRecorderRef.current === recorder) {
						mediaRecorderRef.current = null;
					}
				}
				stopOwnedTracks();
				video.pause();
				recordedChunksRef.current = [];
				rejectOnce(error);
				const preview = previewAudioRef.current;
				if (preview?.video === video && preview.context.state !== "running") {
					// A media element cannot be detached from its failed audio context.
					if (error === trimCancelled) {
						disposePreviewAudio();
						setPreviewKey((key) => key + 1);
					} else restorePreview();
				}
			};

			cancelProcessingRef.current = cancelTrim;

			try {
				const canvas = document.createElement("canvas");
				canvas.width = video.videoWidth;
				canvas.height = video.videoHeight;
				const ctx = canvas.getContext("2d", { alpha: false });

				if (!ctx) {
					throw new Error("Failed to create canvas context");
				}

				const inputFormat = detectVideoInputMimeType(fileState.file);
				const { selectedMimeType, includeAudio } = selectToolRecorderConfig(
					inputFormat,
					hasAudio,
				);

				if (!selectedMimeType) {
					throw new Error(recordingError);
				}

				setVideoState((prev) => ({
					...prev,
					selectedMimeType,
				}));

				if (hasAudio && !includeAudio) throw new Error(audioCaptureError);
				stream = canvas.captureStream(60);
				ownedTracks.push(...(stream.getTracks?.() ?? []));

				video.muted = false;
				if (hasAudio) {
					try {
						let preview = previewAudioRef.current;
						if (preview?.video !== video) {
							disposePreviewAudio();
							const context = new AudioContext();
							try {
								const destination = context.createMediaStreamDestination();
								const source = context.createMediaElementSource(video);
								preview = { video, destination, context };
								previewAudioRef.current = preview;
								source.connect(destination);
								source.connect(context.destination);
							} catch (error) {
								if (previewAudioRef.current?.context === context)
									restorePreview();
								else void context.close().catch(() => {});
								throw error;
							}
						}
						const [track] = preview.destination.stream.getAudioTracks();
						if (!track || track.readyState === "ended")
							throw new Error(audioCaptureError);
						const copy = track.clone();
						ownedTracks.push(copy);
						stream.addTrack(copy);
					} catch {
						throw new Error(audioCaptureError);
					}
				}

				const activeRecorder = new MediaRecorder(stream, {
					mimeType: selectedMimeType,
					videoBitsPerSecond: 5000000,
				});
				recorder = activeRecorder;
				mediaRecorderRef.current = activeRecorder;
				recordedChunksRef.current = [];

				activeRecorder.onerror = () => cancelTrim(new Error(recordingError));
				activeRecorder.ondataavailable = (e) => {
					if (e.data.size > 0) {
						recordedChunksRef.current.push(e.data);
					}
				};

				activeRecorder.onstop = () => {
					activeRecorder.onerror = null;
					try {
						clearActiveHandles();
						stopOwnedTracks();
						if (mediaRecorderRef.current === activeRecorder) {
							mediaRecorderRef.current = null;
						}
						if (settled) return;

						const chunks = recordedChunksRef.current;
						if (chunks.length === 0) throw new Error(recordingError);
						const blob = new Blob(chunks, {
							type: selectedMimeType.split(";")[0],
						});
						const url = URL.createObjectURL(blob);

						setProcessingState((prev) => ({
							...prev,
							outputUrl: url,
						}));

						trackEvent("trimming_tool_trim_completed", {
							fileSize: fileState.file?.size,
							fileName: fileState.file?.name,
							outputSize: blob.size,
							startTime: trimState.startTime,
							endTime: trimState.endTime,
							duration: trimState.endTime - trimState.startTime,
						});

						resolveOnce();
					} catch (error) {
						rejectOnce(error);
					}
				};

				const stopTrimCapture = () => {
					clearActiveHandles();
					if (activeRecorder.state === "recording") {
						activeRecorder.stop();
						video.pause();
					}
				};

				const duration = trimState.endTime - trimState.startTime;
				let recordingStartTime: number | null = null;

				const captureFrame = () => {
					if (settled) return;
					if (video.seeking) {
						rafId = requestAnimationFrame(captureFrame);
						return;
					}
					if (video.currentTime >= trimState.endTime) {
						stopTrimCapture();
						return;
					}

					ctx.drawImage(video, 0, 0, canvas.width, canvas.height);

					if (recordingStartTime === null) {
						recordingStartTime = video.currentTime;
					}

					const elapsed = video.currentTime - trimState.startTime;
					const progress = Math.min((elapsed / duration) * 100, 99);

					setProcessingState((prev) => ({
						...prev,
						progress: Math.round(progress),
					}));

					rafId = requestAnimationFrame(captureFrame);
				};

				const seekToTrimStart = async () => {
					video.currentTime = trimState.startTime;
					if (video.seeking) {
						await new Promise<void>((resolveSeek, rejectSeek) => {
							const cleanupSeek = () => {
								video.removeEventListener("seeked", onSeeked);
								video.removeEventListener("error", onSeekError);
								seekCleanup = null;
							};
							const onSeeked = () => {
								cleanupSeek();
								resolveSeek();
							};
							const onSeekError = () => {
								cleanupSeek();
								rejectSeek(new Error("Failed to seek to trim start time"));
							};
							seekCleanup = cleanupSeek;
							video.addEventListener("seeked", onSeeked, { once: true });
							video.addEventListener("error", onSeekError, { once: true });
						});
					}
				};

				const startPlaybackAndCapture = async () => {
					safetyTimeout = setTimeout(() => {
						cancelTrim(new Error("Timed out starting playback"));
					}, 10_000);
					const preview = hasAudio ? previewAudioRef.current : null;
					if (preview && preview.context.state !== "running") {
						// Unlock playback on the click, but keep the clip paused while audio starts.
						const unlock = video.play();
						video.pause();
						await Promise.all([
							startToolAudio(preview.context, audioStart.signal),
							unlock.catch((error: unknown) => {
								if (
									!(
										error instanceof DOMException && error.name === "AbortError"
									)
								)
									throw error;
							}),
						]);
						if (settled) return;
					}
					await Promise.all([seekToTrimStart(), video.play()]);
					if (settled) return;
					clearTimeout(safetyTimeout);
					ctx.drawImage(video, 0, 0, canvas.width, canvas.height);
					activeRecorder.start(100);
					safetyTimeout = setTimeout(
						() => {
							stopTrimCapture();
						},
						duration * 1000 + 10000,
					);

					video.onended = () => {
						stopTrimCapture();
					};

					rafId = requestAnimationFrame(captureFrame);
				};

				void startPlaybackAndCapture().catch((err) => {
					if (settled) return;
					cancelTrim(err);
				});
			} catch (err) {
				cancelTrim(err);
			}
		});
	};

	const handleDownload = () => {
		if (!processingState.outputUrl || !fileState.file) return;

		const dotIndex = fileState.file.name.lastIndexOf(".");
		const baseName =
			dotIndex !== -1
				? fileState.file.name.substring(0, dotIndex)
				: fileState.file.name;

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
			if (videoState.selectedMimeType.includes("mp4")) {
				extension = "mp4";
			} else if (videoState.selectedMimeType.includes("webm")) {
				extension = "webm";
			} else if (
				videoState.selectedMimeType.includes("quicktime") ||
				videoState.selectedMimeType.includes("mov")
			) {
				extension = "mov";
			}
		}

		const downloadFileName = `${baseName}_trimmed.${extension}`;

		trackEvent("trimming_tool_download_clicked", {
			fileName: downloadFileName,
			startTime: trimState.startTime,
			endTime: trimState.endTime,
			duration: trimState.endTime - trimState.startTime,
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

		if (
			mediaRecorderRef.current &&
			mediaRecorderRef.current.state !== "inactive"
		) {
			mediaRecorderRef.current.ondataavailable = null;
			mediaRecorderRef.current.onstop = null;
			mediaRecorderRef.current.stop();
			mediaRecorderRef.current = null;
		}

		setProcessingState({
			isProcessing: false,
			progress: 0,
			outputUrl: null,
		});

		setFileState((prev) => ({
			...prev,
			error: null,
		}));

		recordedChunksRef.current = [];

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
			cancelProcessingRef.current?.();
			disposePreviewAudio();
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
					!fileState.file || !fileState.videoSrc || processingState.outputUrl
						? "hidden"
						: "bg-black rounded-lg overflow-hidden mb-4"
				}
			>
				<video
					key={previewKey}
					ref={videoPreviewRef}
					src={fileState.videoSrc || undefined}
					controls={!processingState.isProcessing}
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

							<div className="flex items-center space-x-4 mb-4">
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
							</div>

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
								disabled={processingState.isProcessing}
								className="w-full"
							>
								Choose Different Video
							</Button>
						</div>
					</div>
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
				</div>
			)}

			{processingState.outputUrl && (
				<div className="mb-6 p-5 bg-green-50 border border-green-200 rounded-lg">
					<p className="text-green-700 font-medium mb-3">
						Video trimmed successfully!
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
