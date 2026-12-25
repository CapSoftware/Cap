"use client";

import { Button } from "@cap/ui";
import * as MediaParser from "@remotion/media-parser";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useCallback, useEffect, useRef, useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import {
	convertGifToMp4,
	convertMovToMp4,
	convertMp4ToMov,
	convertMp4ToWebm,
	isConversionCancelled,
	type MediaConversionOptions,
} from "@/lib/media-converters";
import { waitForVideoEvent } from "@/lib/wait-for-video-event";

export const SUPPORTED_FORMATS = {
	video: ["mp4", "webm", "mov", "avi", "mkv"],
	audio: ["mp3"],
	image: ["gif"],
};

export const FORMAT_GROUPS = {
	video: ["mp4", "webm", "mov", "avi", "mkv"],
	audio: ["mp3"],
	image: ["gif"],
};

export const CONVERSION_CONFIGS: Record<
	string,
	{
		acceptType: string;
		outputType: string;
		title: (source: string, target: string) => string;
		description: (source: string, target: string) => string;
	}
> = {
	"webm-to-mp4": {
		acceptType: "video/webm",
		outputType: "video/mp4",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert ${source.toUpperCase()} videos to ${target.toUpperCase()} format directly in your browser`,
	},
	"mp4-to-webm": {
		acceptType: "video/mp4",
		outputType: "video/webm",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert ${source.toUpperCase()} videos to ${target.toUpperCase()} format directly in your browser`,
	},
	"mov-to-mp4": {
		acceptType: "video/quicktime",
		outputType: "video/mp4",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert ${source.toUpperCase()} videos to ${target.toUpperCase()} format directly in your browser`,
	},
	"avi-to-mp4": {
		acceptType: "video/x-msvideo",
		outputType: "video/mp4",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert ${source.toUpperCase()} videos to ${target.toUpperCase()} format directly in your browser`,
	},
	"mkv-to-mp4": {
		acceptType: "video/x-matroska",
		outputType: "video/mp4",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert ${source.toUpperCase()} videos to ${target.toUpperCase()} format directly in your browser`,
	},
	"mp4-to-mp3": {
		acceptType: "video/mp4",
		outputType: "audio/mp3",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Extract audio from ${source.toUpperCase()} videos and save as ${target.toUpperCase()} files`,
	},
	"mp4-to-gif": {
		acceptType: "video/mp4",
		outputType: "image/gif",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert ${source.toUpperCase()} videos to animated ${target.toUpperCase()} images`,
	},
	"mp4-to-mov": {
		acceptType: "video/mp4",
		outputType: "video/quicktime",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert ${source.toUpperCase()} videos to ${target.toUpperCase()} format directly in your browser`,
	},
	"gif-to-mp4": {
		acceptType: "image/gif",
		outputType: "video/mp4",
		title: (source, target) =>
			`${source.toUpperCase()} to ${target.toUpperCase()} Converter`,
		description: (source, target) =>
			`Convert animated ${source.toUpperCase()} images to ${target.toUpperCase()} videos directly in your browser`,
	},
};

export const parseFormats = (
	conversionPath: string,
): { sourceFormat: string; targetFormat: string } => {
	const parts = conversionPath.split("-to-");
	return {
		sourceFormat: parts[0] || "webm",
		targetFormat: parts[1] || "mp4",
	};
};

export const getMimeType = (format: string): string => {
	switch (format) {
		case "mp4":
			return "video/mp4";
		case "webm":
			return "video/webm";
		case "mov":
			return "video/quicktime";
		case "avi":
			return "video/x-msvideo";
		case "mkv":
			return "video/x-matroska";
		case "mp3":
			return "audio/mp3";
		case "gif":
			return "image/gif";
		default:
			return "";
	}
};

interface MediaFormatConverterProps {
	initialConversionPath: string;
}

export const MediaFormatConverter = ({
	initialConversionPath,
}: MediaFormatConverterProps) => {
	const router = useRouter();
	const pathname = usePathname() || "";

	const { sourceFormat = "webm", targetFormat = "mp4" } = parseFormats(
		initialConversionPath,
	);

	const [file, setFile] = useState<File | null>(null);
	const [isConverting, setIsConverting] = useState(false);
	const [progress, setProgress] = useState(0);
	const [outputUrl, setOutputUrl] = useState<string | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [mediaEngineLoaded, setMediaEngineLoaded] = useState(true);
	const [isDragging, setIsDragging] = useState(false);
	const [currentSourceFormat, setCurrentSourceFormat] = useState(sourceFormat);
	const [currentTargetFormat, setCurrentTargetFormat] = useState(targetFormat);
	const [_supportedFormats, setSupportedFormats] = useState<string[]>([
		"mp4",
		"webm",
	]);
	const [isSafari, setIsSafari] = useState(false);
	const [isFirefox, setIsFirefox] = useState(false);

	const [gifQuality, setGifQuality] = useState(18);
	const [gifFps, setGifFps] = useState(15);
	const [gifMaxWidth, setGifMaxWidth] = useState(1280);
	const [gifDithering, setGifDithering] = useState(false);

	const conversionPath = `${currentSourceFormat}-to-${currentTargetFormat}`;
	const config = CONVERSION_CONFIGS[conversionPath];

	const fileInputRef = useRef<HTMLInputElement>(null);
	const recordedChunksRef = useRef<Blob[]>([]);
	const parserControllerRef = useRef<{ abort: () => void } | null>(null);
	const conversionIdRef = useRef(0);
	const outputUrlRef = useRef<string | null>(null);

	const revokeOutputUrl = useCallback(() => {
		if (outputUrlRef.current) {
			URL.revokeObjectURL(outputUrlRef.current);
			outputUrlRef.current = null;
		}
	}, []);

	const publishOutputUrl = (blob: Blob): string => {
		revokeOutputUrl();
		const url = URL.createObjectURL(blob);
		outputUrlRef.current = url;
		setOutputUrl(url);
		return url;
	};

	useEffect(() => {
		return () => {
			conversionIdRef.current += 1;
			parserControllerRef.current?.abort();
			parserControllerRef.current = null;
			revokeOutputUrl();
		};
	}, [revokeOutputUrl]);

	useEffect(() => {
		if (
			sourceFormat !== currentSourceFormat ||
			targetFormat !== currentTargetFormat
		) {
			try {
				const basePath = pathname.split("/").slice(0, -1).join("/");
				const newPath = `${basePath}/${currentSourceFormat}-to-${currentTargetFormat}`;
				router.push(newPath);
			} catch (error) {
				console.error("Error updating URL:", error);
			}
		}
	}, [
		currentSourceFormat,
		currentTargetFormat,
		pathname,
		router,
		sourceFormat,
		targetFormat,
	]);

	useEffect(() => {
		const checkSupport = async () => {
			if (MediaRecorder.isTypeSupported("video/webm")) {
				setSupportedFormats((prev) => [...prev, "webm"]);
			}

			trackEvent("media_format_tool_loaded", {
				conversion_path: conversionPath,
			});
		};

		checkSupport();
	}, [conversionPath]);

	useEffect(() => {
		const isSafariBrowser = /^((?!chrome|android).)*safari/i.test(
			navigator.userAgent,
		);
		setIsSafari(isSafariBrowser);

		const isFirefoxBrowser = navigator.userAgent.indexOf("Firefox") !== -1;
		setIsFirefox(isFirefoxBrowser);
	}, []);

	useEffect(() => {
		const loadRemotionModules = async () => {
			try {
				const _parser = await import("@remotion/media-parser");
				setMediaEngineLoaded(true);
			} catch (error) {
				console.error("Failed to load Remotion modules:", error);
				setMediaEngineLoaded(false);
				setError(
					"Failed to load media conversion engine. Please try again later.",
				);
			}
		};

		loadRemotionModules();
	}, []);

	const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		const selectedFile = e.target.files?.[0];
		if (selectedFile) {
			validateAndSetFile(selectedFile);
		}
	};

	const validateAndSetFile = (selectedFile: File) => {
		if (isConverting) return;

		setError(null);
		setFile(null);
		revokeOutputUrl();
		setOutputUrl(null);
		recordedChunksRef.current = [];

		const expectedMimeType = getMimeType(currentSourceFormat);

		let isValidType = false;

		if (currentSourceFormat === "mov") {
			isValidType =
				selectedFile.type === "video/quicktime" ||
				selectedFile.type === "video/mov" ||
				selectedFile.name.toLowerCase().endsWith(".mov");
		} else if (currentSourceFormat === "mkv") {
			isValidType =
				selectedFile.type === "video/x-matroska" ||
				selectedFile.name.toLowerCase().endsWith(".mkv");
		} else if (currentSourceFormat === "avi") {
			isValidType =
				selectedFile.type === "video/x-msvideo" ||
				selectedFile.type === "video/avi" ||
				selectedFile.name.toLowerCase().endsWith(".avi");
		} else {
			isValidType =
				selectedFile.type === expectedMimeType ||
				selectedFile.type.includes(currentSourceFormat) ||
				selectedFile.name.toLowerCase().endsWith(`.${currentSourceFormat}`);
		}

		if (!isValidType) {
			setError(`Please select a ${currentSourceFormat.toUpperCase()} file.`);
			trackEvent("media_format_invalid_file_type", {
				conversion_path: conversionPath,
				fileType: selectedFile.type,
			});
			return;
		}

		if (selectedFile.size > 500 * 1024 * 1024) {
			setError("File size exceeds 500MB limit.");
			trackEvent("media_format_file_too_large", {
				conversion_path: conversionPath,
				fileSize: selectedFile.size,
			});
			return;
		}

		setFile(selectedFile);
		trackEvent("media_format_file_selected", {
			conversion_path: conversionPath,
			fileSize: selectedFile.size,
		});
	};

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

	type ConversionRun = {
		signal: AbortSignal;
		isStale: () => boolean;
		onAbort: (abortFn: () => void) => void;
	};

	const abortError = () =>
		new DOMException("Conversion was cancelled", "AbortError");

	const convertFile = async () => {
		if (!file || !mediaEngineLoaded || !config) return;

		setIsConverting(true);
		setError(null);
		setProgress(0);

		const runId = ++conversionIdRef.current;
		parserControllerRef.current?.abort();
		const abortController = new AbortController();
		const abortCallbacks = new Set<() => void>();
		parserControllerRef.current = {
			abort: () => {
				abortController.abort();
				for (const cb of abortCallbacks) {
					cb();
				}
			},
		};

		const run: ConversionRun = {
			signal: abortController.signal,
			isStale: () =>
				runId !== conversionIdRef.current || abortController.signal.aborted,
			onAbort: (abortFn) => {
				abortCallbacks.add(abortFn);
				if (abortController.signal.aborted) {
					abortFn();
				}
			},
		};

		trackEvent("media_format_conversion_started", {
			conversion_path: conversionPath,
			fileSize: file.size,
		});

		try {
			console.log(`Starting conversion: ${conversionPath}`);
			console.log(`Input file: ${file.name}, size: ${file.size} bytes`);

			if (currentTargetFormat === "mp3" && currentSourceFormat === "mp4") {
				await extractAudioFromVideo(file, run);
			} else if (
				currentTargetFormat === "gif" &&
				currentSourceFormat === "mp4"
			) {
				await convertVideoToGif(file, run);
			} else if (
				currentSourceFormat === "gif" &&
				currentTargetFormat === "mp4"
			) {
				await runInBrowserConversion(file, convertGifToMp4, run);
			} else if (
				currentSourceFormat === "mp4" &&
				currentTargetFormat === "mov"
			) {
				await runInBrowserConversion(file, convertMp4ToMov, run);
			} else if (
				currentSourceFormat === "mov" &&
				currentTargetFormat === "mp4"
			) {
				await runInBrowserConversion(file, convertMovToMp4, run);
			} else if (
				currentSourceFormat === "mp4" &&
				currentTargetFormat === "webm"
			) {
				await runInBrowserConversion(file, convertMp4ToWebm, run);
			} else {
				await convertVideoFormat(file, run);
			}
		} catch (err: unknown) {
			if (runId !== conversionIdRef.current) return;
			console.error("Detailed conversion error:", err);

			if (MediaParser.hasBeenAborted?.(err) || isConversionCancelled(err)) {
				setError("Conversion was cancelled");
			} else {
				let errorMessage = "Conversion failed: ";
				if (err instanceof Error && err.message) {
					errorMessage += err.message;
				} else if (typeof err === "string") {
					errorMessage += err;
				} else {
					errorMessage += "Unknown error occurred during conversion";
				}

				setError(errorMessage);

				trackEvent("media_format_conversion_failed", {
					conversion_path: conversionPath,
					fileSize: file.size,
					error: err instanceof Error ? err.message : "Unknown error",
				});
			}
		} finally {
			if (runId === conversionIdRef.current) {
				setIsConverting(false);
				parserControllerRef.current = null;
			}
		}
	};

	const runInBrowserConversion = async (
		inputFile: File,
		convert: (input: File, options: MediaConversionOptions) => Promise<Blob>,
		run: ConversionRun,
	): Promise<void> => {
		const blob = await convert(inputFile, {
			signal: run.signal,
			onProgress: (value) => {
				if (!run.isStale()) {
					setProgress(Math.min(Math.round(value * 100), 99));
				}
			},
		});
		if (run.isStale()) return;

		publishOutputUrl(blob);
		setProgress(100);
		recordedChunksRef.current = [blob];

		trackEvent("media_format_conversion_completed", {
			conversion_path: conversionPath,
			fileSize: inputFile.size,
			outputSize: blob.size,
		});
	};

	const extractAudioFromVideo = async (
		inputFile: File,
		run: ConversionRun,
	): Promise<void> => {
		try {
			const webcodecs = await import("@remotion/webcodecs");
			if (run.isStale()) throw abortError();

			const controller = webcodecs.webcodecsController();
			run.onAbort(() => controller.abort());

			const result = await webcodecs.convertMedia({
				src: inputFile,
				container: "wav",
				onProgress: ({ overallProgress }) => {
					if (!run.isStale() && overallProgress !== null) {
						setProgress(Math.min(Math.round(overallProgress * 100), 99));
					}
				},
				controller,
			});
			if (run.isStale()) return;

			const blob = await result.save();
			if (run.isStale()) return;

			publishOutputUrl(blob);
			setProgress(100);

			trackEvent("media_format_conversion_completed", {
				conversion_path: conversionPath,
				fileSize: inputFile.size,
				outputSize: blob.size,
			});
		} catch (error) {
			console.error("Error extracting audio:", error);
			throw error;
		}
	};

	const convertVideoToGif = async (
		inputFile: File,
		run: ConversionRun,
	): Promise<void> => {
		const videoElement = document.createElement("video");
		let videoUrl: string | undefined;
		const releaseVideo = () => {
			if (!videoUrl) return;
			URL.revokeObjectURL(videoUrl);
			videoUrl = undefined;
			videoElement.pause();
			videoElement.removeAttribute("src");
			videoElement.load();
		};
		run.onAbort(releaseVideo);
		const waitVideo = async (
			event: "loadedmetadata" | "loadeddata" | "seeked",
			trigger: () => void,
		) => {
			if (run.isStale()) throw abortError();
			await new Promise<void>((resolveWait, rejectWait) => {
				let done = false;
				const onAbort = () => {
					if (done) return;
					done = true;
					rejectWait(abortError());
				};
				run.signal.addEventListener("abort", onAbort, { once: true });
				waitForVideoEvent(videoElement, event, trigger)
					.then(() => {
						run.signal.removeEventListener("abort", onAbort);
						if (!done) {
							done = true;
							resolveWait();
						}
					})
					.catch((err) => {
						run.signal.removeEventListener("abort", onAbort);
						if (!done) {
							done = true;
							rejectWait(err);
						}
					});
			});
		};

		try {
			const parser = await import("@remotion/media-parser");
			await import("@remotion/webcodecs");
			if (run.isStale()) throw abortError();

			const controller = parser.mediaParserController
				? parser.mediaParserController()
				: null;
			if (controller) {
				run.onAbort(() => controller.abort());
			}

			console.log(`Starting video to GIF conversion`);
			console.log(
				`Input file: ${inputFile.name}, size: ${inputFile.size} bytes`,
			);

			const isCanvasSupported = !!document
				.createElement("canvas")
				.getContext("2d");
			if (!isCanvasSupported) {
				throw new Error(
					"Your browser doesn't support canvas operations required for GIF conversion",
				);
			}

			const metadata = await parser.parseMedia({
				src: inputFile,
				fields: {
					durationInSeconds: true,
					dimensions: true,
					videoCodec: true,
				},
			});
			if (run.isStale()) throw abortError();

			console.log("Video metadata for GIF conversion:", metadata);

			const originalWidth = metadata.dimensions?.width || 1920;
			const originalHeight = metadata.dimensions?.height || 1080;
			const maxWidth = gifMaxWidth;
			const scale = originalWidth > maxWidth ? maxWidth / originalWidth : 1;
			const targetWidth = Math.max(1, Math.floor(originalWidth * scale));
			const targetHeight = Math.max(1, Math.floor(originalHeight * scale));

			const GifModule = await import("gif.js");
			if (run.isStale()) throw abortError();
			const GIF = GifModule.default;

			videoElement.muted = true;
			videoElement.playsInline = true;
			videoElement.preload = "auto";
			videoUrl = URL.createObjectURL(inputFile);
			const sourceUrl = videoUrl;
			await waitVideo("loadedmetadata", () => {
				videoElement.src = sourceUrl;
			});
			if (run.isStale()) throw abortError();

			const videoDuration = videoElement.duration;
			if (!Number.isFinite(videoDuration) || videoDuration <= 0) {
				throw new Error(
					"Could not determine a valid video duration for GIF conversion.",
				);
			}

			const fps = gifFps;
			const frameCount = Math.max(
				1,
				Math.min(Math.floor(videoDuration * fps), gifFps * 15),
			);
			const frameDelay = (videoDuration * 1000) / frameCount;

			const canvas = document.createElement("canvas");
			canvas.width = targetWidth;
			canvas.height = targetHeight;
			const ctx = canvas.getContext("2d");

			if (!ctx) {
				throw new Error("Failed to get canvas context");
			}

			const gifEncoder = new GIF({
				workers: 2,
				quality: gifQuality,
				width: targetWidth,
				height: targetHeight,
				workerScript: "/gif.worker.js",
				dither: gifDithering,
			});
			run.onAbort(() => {
				(gifEncoder as { abort?: () => void }).abort?.();
			});

			const captureFrame = async (
				time: number,
				isFirstFrame: boolean,
			): Promise<void> => {
				if (isFirstFrame) {
					if (videoElement.readyState < 2) {
						await waitVideo("loadeddata", () => {});
					}
					if (run.isStale()) throw abortError();
					// Ensure frame 0 is actually painted instead of skipping a no-op seek at t=0.
					if (Math.abs(videoElement.currentTime - time) <= 1e-6) {
						const primeTime = Math.min(1e-3, videoDuration * 0.5);
						if (primeTime > 1e-6) {
							await waitVideo("seeked", () => {
								videoElement.currentTime = primeTime;
							});
							if (run.isStale()) throw abortError();
							await waitVideo("seeked", () => {
								videoElement.currentTime = time;
							});
						}
					} else {
						await waitVideo("seeked", () => {
							videoElement.currentTime = time;
						});
					}
				} else if (Math.abs(videoElement.currentTime - time) > 1e-6) {
					await waitVideo("seeked", () => {
						videoElement.currentTime = time;
					});
				}
				if (run.isStale()) throw abortError();
				ctx.drawImage(videoElement, 0, 0, targetWidth, targetHeight);
				gifEncoder.addFrame(canvas, { delay: frameDelay, copy: true });
			};

			gifEncoder.on("progress", (encodeProgress: number) => {
				if (!run.isStale()) {
					setProgress(Math.min(Math.round(50 + encodeProgress * 45), 95));
				}
			});

			await videoElement.play();
			videoElement.pause();

			if (run.isStale()) throw abortError();
			setProgress(5);

			const frameInterval = videoDuration / frameCount;
			for (let i = 0; i < frameCount; i++) {
				if (run.isStale()) throw abortError();
				const frameTime = i * frameInterval;
				await captureFrame(frameTime, i === 0);
				if (run.isStale()) throw abortError();

				const captureProgress = ((i + 1) / frameCount) * 45;
				setProgress(Math.min(Math.round(5 + captureProgress), 50));
			}

			setProgress(50);

			const gifBlob = await new Promise<Blob>((resolve, reject) => {
				let settled = false;
				const finishWith = (cb: () => void) => {
					if (settled) return;
					settled = true;
					cb();
				};
				run.onAbort(() => {
					finishWith(() => reject(abortError()));
				});
				gifEncoder.on("finished", (blob: Blob) => {
					finishWith(() => resolve(blob));
				});
				gifEncoder.on("error", (err: unknown) => {
					finishWith(() =>
						reject(
							err instanceof Error ? err : new Error("GIF encoding failed"),
						),
					);
				});
				gifEncoder.render();
			});

			if (run.isStale()) return;
			publishOutputUrl(gifBlob);
			setProgress(100);

			recordedChunksRef.current = [gifBlob];

			trackEvent("media_format_conversion_completed", {
				conversion_path: conversionPath,
				fileSize: inputFile.size,
				outputSize: gifBlob.size,
			});
		} catch (error) {
			console.error("Error converting video to GIF:", error);

			if (!run.isStale()) {
				if (
					MediaParser.hasBeenAborted?.(error) ||
					isConversionCancelled(error)
				) {
					setError("Conversion was cancelled");
				} else {
					let errorMessage = "GIF conversion failed: ";

					if (error instanceof Error) {
						errorMessage += error.message;
					} else if (typeof error === "string") {
						errorMessage += error;
					} else {
						errorMessage += "Unknown error occurred during conversion";
					}

					setError(errorMessage);
				}
			}

			throw error;
		} finally {
			releaseVideo();
		}
	};

	const convertVideoFormat = async (
		inputFile: File,
		run: ConversionRun,
	): Promise<void> => {
		try {
			const parser = await import("@remotion/media-parser");
			const webcodecs = await import("@remotion/webcodecs");
			if (run.isStale()) throw abortError();

			const onProgress = ({
				overallProgress,
			}: {
				overallProgress: number | null;
			}) => {
				if (!run.isStale() && overallProgress !== null) {
					setProgress(Math.min(Math.round(overallProgress * 100), 99));
				}
			};

			const controller = webcodecs.webcodecsController();
			run.onAbort(() => controller.abort());

			console.log(`Starting conversion with Remotion: ${conversionPath}`);
			console.log(
				`Input file: ${inputFile.name}, size: ${inputFile.size} bytes`,
			);

			const canUseWebCodecs =
				typeof VideoDecoder !== "undefined" &&
				typeof AudioDecoder !== "undefined" &&
				typeof ArrayBuffer.prototype.resize === "function";

			if (!canUseWebCodecs) {
				throw new Error(
					"Your browser doesn't support WebCodecs. Try using Chrome or Edge.",
				);
			}

			const metadata = await parser.parseMedia({
				src: inputFile,
				fields: {
					durationInSeconds: true,
					dimensions: true,
					videoCodec: true,
				},
			});
			if (run.isStale()) throw abortError();

			console.log("Video metadata:", metadata);

			const outputContainer = currentTargetFormat === "webm" ? "webm" : "mp4";

			let videoCodec;
			if (outputContainer === "webm") {
				videoCodec = "vp8";
			} else {
				videoCodec = "h264";
			}

			const result = await webcodecs.convertMedia({
				src: inputFile,
				container: outputContainer as any,
				videoCodec: videoCodec as any,
				onProgress,
				controller,
				expectedDurationInSeconds: metadata.durationInSeconds || undefined,
			});
			if (run.isStale()) return;

			const blob = await result.save();
			if (run.isStale()) return;

			publishOutputUrl(blob);
			setProgress(100);

			recordedChunksRef.current = [blob];

			trackEvent("media_format_conversion_completed", {
				conversion_path: conversionPath,
				fileSize: inputFile.size,
				outputSize: blob.size,
			});
		} catch (error) {
			console.error("Error converting video format:", error);

			if (!run.isStale()) {
				if (
					MediaParser.hasBeenAborted?.(error) ||
					isConversionCancelled(error)
				) {
					setError("Conversion was cancelled");
				} else {
					let errorMessage = "Conversion failed: ";

					if (error instanceof Error) {
						errorMessage += error.message;
					} else if (typeof error === "string") {
						errorMessage += error;
					} else {
						errorMessage += "Unknown error occurred during conversion";
					}

					setError(errorMessage);
				}
			}

			throw error;
		}
	};

	const handleDownload = () => {
		if (!outputUrl || !file) return;

		let actualExtension = currentTargetFormat;

		if (recordedChunksRef.current.length > 0) {
			const firstChunk = recordedChunksRef.current[0];
			if (firstChunk) {
				const type = firstChunk.type;

				if (type.includes("mp4")) {
					actualExtension = "mp4";
				} else if (type.includes("webm")) {
					actualExtension = "webm";
				} else if (type.includes("mp3")) {
					actualExtension = "mp3";
				} else if (type.includes("gif")) {
					actualExtension = "gif";
				}
			}
		}

		const fileExtension = `.${currentSourceFormat}`;
		const newExtension = `.${actualExtension}`;
		const downloadFileName = file.name.replace(
			new RegExp(`${fileExtension}$`, "i"),
			newExtension,
		);

		trackEvent("media_format_download_clicked", {
			conversion_path: conversionPath,
		});

		const link = document.createElement("a");
		link.href = outputUrl;
		link.download = downloadFileName;
		link.click();
	};

	const resetConverter = () => {
		conversionIdRef.current += 1;

		if (parserControllerRef.current) {
			parserControllerRef.current.abort();
			parserControllerRef.current = null;
		}

		revokeOutputUrl();

		setIsConverting(false);
		setFile(null);
		setOutputUrl(null);
		setProgress(0);
		setError(null);
		recordedChunksRef.current = [];

		trackEvent("media_format_reset", { conversion_path: conversionPath });

		if (fileInputRef.current) {
			fileInputRef.current.value = "";
		}
	};

	const getValidSourceFormats = () => {
		return Object.keys(CONVERSION_CONFIGS)
			.map((path) => {
				const { sourceFormat } = parseFormats(path);
				return sourceFormat;
			})
			.filter((value, index, self) => self.indexOf(value) === index);
	};

	const getValidTargetFormats = (source: string) => {
		return Object.keys(CONVERSION_CONFIGS)
			.filter((path) => path.startsWith(`${source}-to-`))
			.map((path) => {
				const { targetFormat } = parseFormats(path);
				return targetFormat;
			});
	};

	const validSourceFormats = getValidSourceFormats();
	const validTargetFormats = getValidTargetFormats(currentSourceFormat);

	const handleSourceFormatChange = (newSourceFormat: string) => {
		setCurrentSourceFormat(newSourceFormat);
		const newValidTargets = getValidTargetFormats(newSourceFormat);
		if (
			newValidTargets.length > 0 &&
			!newValidTargets.includes(currentTargetFormat)
		) {
			if (newValidTargets[0]) {
				setCurrentTargetFormat(newValidTargets[0]);
			}
		}
		resetConverter();
	};

	const handleTargetFormatChange = (newTargetFormat: string) => {
		setCurrentTargetFormat(newTargetFormat);
		resetConverter();
	};

	if (!config) {
		return (
			<div className="p-6 bg-red-50 border border-red-200 rounded-lg text-red-600">
				<p>Unsupported conversion: {conversionPath}</p>
				<Link
					href="/tools/convert"
					className="mt-4 inline-flex items-center text-blue-600 hover:text-blue-800"
				>
					← Back to Conversion Tools
				</Link>
			</div>
		);
	}

	return (
		<div className="w-full">
			<h2 className="text-2xl font-semibold text-center mb-6">
				{config.title(currentSourceFormat, currentTargetFormat)}
			</h2>

			<div className="w-full mb-6">
				<div className="flex flex-col sm:flex-row items-center justify-center gap-3 sm:gap-2">
					<div className="w-full sm:w-auto flex flex-col sm:flex-row items-center">
						<span className="w-full sm:w-auto text-center sm:text-left mb-2 sm:mb-0 sm:mr-2 text-gray-700 font-medium">
							From:
						</span>
						<div className="flex flex-wrap justify-center gap-2 w-full">
							{validSourceFormats.map((format) => (
								<Link
									key={format}
									href={`/tools/convert/${format}-to-${
										getValidTargetFormats(format).includes(currentTargetFormat)
											? currentTargetFormat
											: getValidTargetFormats(format)[0]
									}`}
									onClick={(e) => {
										e.preventDefault();
										handleSourceFormatChange(format);
									}}
									className={`px-3 py-1.5 rounded-md text-sm font-medium text-center min-w-[60px] ${
										currentSourceFormat === format
											? "bg-blue-600 text-white"
											: "bg-gray-200 text-gray-800 hover:bg-gray-300"
									}`}
									aria-label={`Convert from ${format.toUpperCase()} format`}
								>
									{format.toUpperCase()}
								</Link>
							))}
						</div>
					</div>

					<span className="hidden sm:block mx-2 text-gray-400">→</span>
					<div className="w-full sm:hidden flex justify-center my-2">
						<span className="text-gray-400 text-xl">↓</span>
					</div>

					<div className="w-full sm:w-auto flex flex-col sm:flex-row items-center">
						<span className="w-full sm:w-auto text-center sm:text-left mb-2 sm:mb-0 sm:mr-2 text-gray-700 font-medium">
							To:
						</span>
						<div className="flex flex-wrap justify-center gap-2 w-full">
							{validTargetFormats.map((format) => (
								<Link
									key={format}
									href={`/tools/convert/${currentSourceFormat}-to-${format}`}
									onClick={(e) => {
										e.preventDefault();
										handleTargetFormatChange(format);
									}}
									className={`px-3 py-1.5 rounded-md text-sm font-medium text-center min-w-[60px] ${
										currentTargetFormat === format
											? "bg-blue-600 text-white"
											: "bg-gray-200 text-gray-800 hover:bg-gray-300"
									}`}
									aria-label={`Convert to ${format.toUpperCase()} format`}
								>
									{format.toUpperCase()}
								</Link>
							))}
						</div>
					</div>
				</div>
			</div>

			{currentTargetFormat === "gif" && (
				<div className="mb-6 border border-gray-200 rounded-lg p-4">
					<h3 className="text-lg font-medium mb-3">GIF Settings</h3>
					<div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
						<div>
							<label className="block text-sm font-medium text-gray-700 mb-1">
								Quality (Lower is better)
							</label>
							<div className="flex items-center">
								<input
									type="range"
									min="1"
									max="20"
									value={gifQuality}
									onChange={(e) => setGifQuality(parseInt(e.target.value, 10))}
									className="w-full"
								/>
								<span className="ml-2 text-sm w-8 text-gray-600">
									{gifQuality}
								</span>
							</div>
							<p className="text-xs text-gray-500 mt-1">
								Lower values produce higher quality GIFs but larger file sizes
							</p>
						</div>
						<div>
							<label className="block text-sm font-medium text-gray-700 mb-1">
								Frames Per Second
							</label>
							<div className="flex items-center">
								<input
									type="range"
									min="5"
									max="30"
									value={gifFps}
									onChange={(e) => setGifFps(parseInt(e.target.value, 10))}
									className="w-full"
								/>
								<span className="ml-2 text-sm w-8 text-gray-600">{gifFps}</span>
							</div>
							<p className="text-xs text-gray-500 mt-1">
								Higher values create smoother animations but larger files
							</p>
						</div>
						<div>
							<label className="block text-sm font-medium text-gray-700 mb-1">
								Max Width (px)
							</label>
							<div className="flex items-center">
								<input
									type="range"
									min="240"
									max="1280"
									step="80"
									value={gifMaxWidth}
									onChange={(e) => setGifMaxWidth(parseInt(e.target.value, 10))}
									className="w-full"
								/>
								<span className="ml-2 text-sm w-10 text-gray-600">
									{gifMaxWidth}
								</span>
							</div>
							<p className="text-xs text-gray-500 mt-1">
								Larger sizes give higher resolution but increase file size
							</p>
						</div>
						<div>
							<label className="flex items-center text-sm font-medium text-gray-700 cursor-pointer">
								<input
									type="checkbox"
									checked={gifDithering}
									onChange={(e) => setGifDithering(e.target.checked)}
									className="rounded mr-2"
								/>
								Enable Dithering
							</label>
							<p className="text-xs text-gray-500 mt-1">
								Dithering can improve color appearance but may introduce noise
							</p>
						</div>
					</div>
				</div>
			)}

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
					accept={getMimeType(currentSourceFormat)}
					disabled={isConverting}
					className="hidden"
					onChange={handleFileChange}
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
								Drag and drop your {currentSourceFormat.toUpperCase()} file here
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
						</>
					)}
				</div>
			</div>

			{error && (
				<div className="mb-6 p-4 bg-red-50 border border-red-200 rounded-lg text-red-600">
					{error}
				</div>
			)}

			{isConverting && (
				<div className="mb-6">
					<p className="text-center text-gray-700 mb-2">
						Converting... {progress}%
					</p>
					<div className="w-full bg-gray-200 rounded-full h-2">
						<div
							className="bg-blue-600 h-2 rounded-full transition-all"
							style={{ width: `${progress}%` }}
						></div>
					</div>
				</div>
			)}

			{outputUrl && (
				<div className="mb-6 p-5 bg-green-50 border border-green-200 rounded-lg">
					<p className="text-green-700 font-medium mb-3">
						Conversion complete!
					</p>
					{config.outputType.startsWith("video/") && (
						<video
							src={outputUrl}
							controls
							className="w-full rounded-lg mb-4 bg-black"
							style={{ maxHeight: "300px" }}
						></video>
					)}
					{config.outputType.startsWith("audio/") && (
						<audio
							src={outputUrl}
							controls
							className="w-full rounded-lg mb-4"
						></audio>
					)}
					{config.outputType.startsWith("image/") && (
						<img
							src={outputUrl}
							alt="Converted GIF"
							className="max-w-full rounded-lg mb-4 mx-auto"
							style={{ maxHeight: "300px" }}
						/>
					)}
					<div className="flex flex-col sm:flex-row space-y-3 sm:space-y-0 sm:space-x-3">
						<Button
							variant="primary"
							onClick={handleDownload}
							className="w-full"
						>
							Download {currentTargetFormat.toUpperCase()}
						</Button>
					</div>
				</div>
			)}

			<div className="flex flex-col sm:flex-row space-y-3 sm:space-y-0 sm:space-x-3">
				{file && !isConverting && !outputUrl && (
					<Button
						variant="primary"
						onClick={convertFile}
						disabled={!mediaEngineLoaded || isConverting}
						className="w-full"
					>
						Convert to {currentTargetFormat.toUpperCase()}
					</Button>
				)}

				{(file || outputUrl) && (
					<Button
						variant="white"
						onClick={resetConverter}
						disabled={isConverting}
						className="w-full"
					>
						{outputUrl ? "Convert Another File" : "Reset"}
					</Button>
				)}
			</div>

			<div className="mt-8 pt-6 border-t border-gray-200 text-sm text-gray-500 text-center">
				<p>
					This converter works entirely in your browser. Your files are never
					uploaded to any server.
				</p>
				{isSafari && (
					<div className="mt-3 p-3 bg-yellow-50 border border-yellow-200 rounded-md text-yellow-700">
						<p>
							<strong>Safari Compatibility Notice:</strong> Safari has limited
							support for some media conversion features. For best results,
							consider using Chrome or Firefox.
						</p>
					</div>
				)}
				{isFirefox &&
					currentSourceFormat === "webm" &&
					currentTargetFormat === "mp4" && (
						<div className="mt-3 p-3 bg-yellow-50 border border-yellow-200 rounded-md text-yellow-700">
							<p>
								<strong>Firefox Compatibility Notice:</strong> Firefox doesn't
								fully support converting WebM to MP4. The file will be encoded
								using WebM container format. For best results, try using Chrome.
							</p>
						</div>
					)}
				{currentTargetFormat === "gif" && (
					<div className="mt-3 p-3 bg-blue-50 border border-blue-200 rounded-md text-blue-700">
						<p>
							<strong>GIF Conversion:</strong> Converting to GIF format may take
							some time and result in larger file sizes. For high-quality
							results with smaller files, consider using the WebM or MP4 format
							instead.
						</p>
					</div>
				)}
			</div>
		</div>
	);
};
