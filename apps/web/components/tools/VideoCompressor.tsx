"use client";

import { Button } from "@cap/ui";
import type { Input } from "mediabunny";
import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { trackEvent } from "@/app/utils/analytics";
import {
	COMPRESSION_PRESETS,
	type CompressionPresetId,
	formatFileSize,
	getCompressedFileName,
	getCompressionPreset,
	getOutputDimensions,
	getSizeReduction,
	getTargetBitrates,
	isSupportedCompressorFile,
	MAX_COMPRESSOR_FILE_SIZE,
	RESOLUTION_LIMITS,
	type ResolutionLimitId,
} from "@/lib/video-compressor";

const UNSUPPORTED_BROWSER_MESSAGE =
	"Your browser can't compress video on this device. Try the latest Chrome or Edge on a desktop computer.";

type CompressionResult = {
	url: string;
	size: number;
	width: number;
	height: number;
};

const hasWebCodecs = () =>
	typeof VideoDecoder !== "undefined" &&
	typeof VideoEncoder !== "undefined" &&
	typeof AudioDecoder !== "undefined" &&
	typeof AudioEncoder !== "undefined";

const isCancelError = (error: unknown) =>
	error instanceof Error && error.name === "ConversionCanceledError";

export const VideoCompressor = () => {
	const [file, setFile] = useState<File | null>(null);
	const [presetId, setPresetId] = useState<CompressionPresetId>("balanced");
	const [resolution, setResolution] = useState<ResolutionLimitId>("original");
	const [isCompressing, setIsCompressing] = useState(false);
	const [progress, setProgress] = useState(0);
	const [result, setResult] = useState<CompressionResult | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [isDragging, setIsDragging] = useState(false);
	const [isSupported, setIsSupported] = useState(true);

	const fileInputRef = useRef<HTMLInputElement>(null);
	const cancelRef = useRef<(() => void) | null>(null);
	const resultUrlRef = useRef<string | null>(null);
	// Each compression run gets a number. Leaving the page or resetting moves the number on, so a run
	// that is still preparing knows to stop instead of encoding for nobody.
	const runRef = useRef(0);

	useEffect(() => {
		const supported = hasWebCodecs();
		setIsSupported(supported);
		trackEvent("video_compressor_loaded", { supported });

		return () => {
			runRef.current += 1;
			cancelRef.current?.();
			if (resultUrlRef.current) URL.revokeObjectURL(resultUrlRef.current);
		};
	}, []);

	const clearResult = () => {
		if (resultUrlRef.current) {
			URL.revokeObjectURL(resultUrlRef.current);
			resultUrlRef.current = null;
		}
		setResult(null);
	};

	const validateAndSetFile = (selectedFile: File) => {
		if (isCompressing) return;

		setError(null);
		clearResult();

		if (!isSupportedCompressorFile(selectedFile)) {
			setFile(null);
			setError("Please choose an MP4, MOV or WebM video.");
			trackEvent("video_compressor_invalid_file_type", {
				fileType: selectedFile.type,
			});
			return;
		}

		if (selectedFile.size > MAX_COMPRESSOR_FILE_SIZE) {
			setFile(null);
			setError("This file is larger than 500 MB.");
			trackEvent("video_compressor_file_too_large", {
				fileSize: selectedFile.size,
			});
			return;
		}

		setFile(selectedFile);
		trackEvent("video_compressor_file_selected", {
			fileSize: selectedFile.size,
			fileType: selectedFile.type,
		});
	};

	const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
		const selectedFile = e.target.files?.[0];
		if (selectedFile) validateAndSetFile(selectedFile);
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
		if (droppedFile) validateAndSetFile(droppedFile);
	};

	const compressVideo = async () => {
		if (!file || isCompressing) return;

		if (!hasWebCodecs()) {
			setIsSupported(false);
			setError(UNSUPPORTED_BROWSER_MESSAGE);
			return;
		}

		setIsCompressing(true);
		setError(null);
		setProgress(0);
		clearResult();

		runRef.current += 1;
		const run = runRef.current;
		const isStale = () => run !== runRef.current;

		const preset = getCompressionPreset(presetId);
		let input: Input | null = null;
		trackEvent("video_compressor_started", {
			fileSize: file.size,
			fileType: file.type,
			preset: preset.id,
			resolution,
		});

		try {
			const {
				ALL_FORMATS,
				BlobSource,
				BufferTarget,
				Conversion,
				Input: MediaInput,
				Mp4OutputFormat,
				Output,
				canEncodeAudio,
				canEncodeVideo,
			} = await import("mediabunny");

			input = new MediaInput({
				source: new BlobSource(file),
				formats: ALL_FORMATS,
			});

			const videoTrack = await input.getPrimaryVideoTrack();
			if (!videoTrack) {
				throw new Error("This file has no video track.");
			}

			const [durationSeconds, packetStats] = await Promise.all([
				input.computeDuration(),
				videoTrack.computePacketStats(120).catch(() => null),
			]);

			const { width, height } = getOutputDimensions(
				videoTrack.displayWidth,
				videoTrack.displayHeight,
				resolution,
			);
			const bitrates = getTargetBitrates({
				fileSize: file.size,
				durationSeconds,
				width,
				height,
				frameRate: packetStats?.averagePacketRate ?? null,
				preset,
			});

			if (
				!(await canEncodeVideo("avc", {
					width,
					height,
					bitrate: bitrates.video,
				}))
			) {
				throw new Error(UNSUPPORTED_BROWSER_MESSAGE);
			}

			const canEncodeAac = await canEncodeAudio("aac", {
				bitrate: bitrates.audio,
			});

			const output = new Output({
				format: new Mp4OutputFormat({ fastStart: "in-memory" }),
				target: new BufferTarget(),
			});

			const conversion = await Conversion.init({
				input,
				output,
				video: {
					codec: "avc",
					width,
					height,
					fit: "contain",
					bitrate: bitrates.video,
					forceTranscode: true,
				},
				audio: canEncodeAac
					? { codec: "aac", bitrate: bitrates.audio }
					: { codec: "aac" },
			});

			if (!conversion.isValid || conversion.discardedTracks.length > 0) {
				const lostAudio = conversion.discardedTracks.some(
					({ track }) => track.type === "audio",
				);
				throw new Error(
					lostAudio
						? "Your browser can't encode this video's audio as MP4. Try the latest Chrome or Edge."
						: "Your browser can't read this video. Try converting it to MP4 first, or use the latest Chrome or Edge.",
				);
			}

			if (isStale()) {
				void conversion.cancel().catch(() => {});
				return;
			}

			let timer: ReturnType<typeof setInterval> | undefined;
			try {
				await new Promise<void>((resolve, reject) => {
					const cancel = () => {
						reject(new Error(UNSUPPORTED_BROWSER_MESSAGE));
						void conversion.cancel().catch(() => {});
					};
					cancelRef.current = cancel;
					let idleSeconds = 0;
					let idleLimit = 30;
					timer = setInterval(() => {
						if (idleLimit === 30 && output.state === "finalizing") {
							idleSeconds = 0;
							idleLimit = 120;
						}
						idleSeconds += 1;
						if (idleSeconds >= idleLimit) cancel();
					}, 1000);
					let previous = 0;
					conversion.onProgress = (value) => {
						if (isStale()) return;
						if (value <= previous) return;
						previous = value;
						idleSeconds = 0;
						setProgress(Math.min(Math.round(value * 100), 99));
					};
					conversion.execute().then(resolve, reject);
				});
			} finally {
				clearInterval(timer);
				conversion.onProgress = undefined;
			}
			if (isStale()) return;

			const buffer = output.target.buffer;
			if (!buffer) {
				throw new Error("The compressed video came out empty.");
			}

			const blob = new Blob([buffer], { type: "video/mp4" });
			const url = URL.createObjectURL(blob);
			resultUrlRef.current = url;
			setResult({ url, size: blob.size, width, height });
			setProgress(100);

			trackEvent("video_compressor_completed", {
				fileSize: file.size,
				outputSize: blob.size,
				preset: preset.id,
				resolution,
			});
		} catch (err) {
			if (isCancelError(err) || isStale()) return;

			console.error("Video compression failed:", err);
			const message =
				err instanceof Error && err.message
					? err.message
					: "Something went wrong while compressing this video.";
			setError(
				message === UNSUPPORTED_BROWSER_MESSAGE
					? message
					: `Compression failed: ${message}`,
			);
			trackEvent("video_compressor_failed", {
				fileSize: file.size,
				preset: preset.id,
				resolution,
				error: err instanceof Error ? err.message : "Unknown error",
			});
		} finally {
			input?.dispose();
			if (!isStale()) {
				cancelRef.current = null;
				setIsCompressing(false);
			}
		}
	};

	const handleDownload = () => {
		if (!result || !file) return;

		trackEvent("video_compressor_download_clicked", {
			fileSize: file.size,
			outputSize: result.size,
			preset: presetId,
			resolution,
		});

		const link = document.createElement("a");
		link.href = result.url;
		link.download = getCompressedFileName(file.name);
		link.click();
	};

	const resetCompressor = () => {
		runRef.current += 1;
		cancelRef.current?.();
		cancelRef.current = null;
		clearResult();
		setFile(null);
		setProgress(0);
		setError(null);
		setIsCompressing(false);
		trackEvent("video_compressor_reset");

		if (fileInputRef.current) fileInputRef.current.value = "";
	};

	const reduction =
		result && file ? getSizeReduction(file.size, result.size) : 0;

	return (
		<div className="w-full">
			<h2 className="text-2xl font-semibold text-center mb-6">
				Compress your video
			</h2>

			<div className="mb-6">
				<p className="block text-sm font-medium text-gray-700 mb-2">Size</p>
				<div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
					{COMPRESSION_PRESETS.map((preset) => (
						<button
							key={preset.id}
							type="button"
							disabled={isCompressing}
							aria-pressed={presetId === preset.id}
							onClick={() => {
								if (preset.id === presetId) return;
								setPresetId(preset.id);
								clearResult();
							}}
							className={`px-3 py-2 rounded-md text-left sm:text-center transition-colors ${
								presetId === preset.id
									? "bg-blue-600 text-white"
									: "bg-gray-200 text-gray-800 hover:bg-gray-300"
							}`}
						>
							<span className="block text-sm font-medium">{preset.label}</span>
							<span
								className={`block text-xs ${
									presetId === preset.id ? "text-blue-100" : "text-gray-600"
								}`}
							>
								{preset.hint}
							</span>
						</button>
					))}
				</div>
			</div>

			<div className="mb-6">
				<p className="block text-sm font-medium text-gray-700 mb-2">
					Max resolution
				</p>
				<div className="flex flex-wrap gap-2">
					{RESOLUTION_LIMITS.map((option) => (
						<button
							key={option.id}
							type="button"
							disabled={isCompressing}
							aria-pressed={resolution === option.id}
							onClick={() => {
								if (option.id === resolution) return;
								setResolution(option.id);
								clearResult();
							}}
							className={`px-3 py-2 rounded-md text-sm font-medium transition-colors ${
								resolution === option.id
									? "bg-blue-600 text-white"
									: "bg-gray-200 text-gray-800 hover:bg-gray-300"
							}`}
						>
							{option.label}
						</button>
					))}
				</div>
				<p className="text-xs text-gray-500 mt-2">
					Videos are only scaled down, never up.
				</p>
			</div>

			<input
				type="file"
				accept="video/mp4,video/quicktime,video/webm,video/x-m4v,.mp4,.mov,.m4v,.webm"
				className="hidden"
				onChange={handleFileChange}
				disabled={isCompressing}
				ref={fileInputRef}
			/>

			<button
				type="button"
				disabled={isCompressing}
				className={`w-full border-2 border-dashed rounded-lg p-8 mb-6 flex flex-col items-center justify-center cursor-pointer transition-colors ${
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
				<div className="text-center">
					{!file ? (
						<>
							<svg
								className="mx-auto h-12 w-12 text-gray-400 mb-3"
								fill="none"
								viewBox="0 0 24 24"
								stroke="currentColor"
								aria-hidden="true"
							>
								<path
									strokeLinecap="round"
									strokeLinejoin="round"
									strokeWidth={2}
									d="M7 16a4 4 0 01-.88-7.903A5 5 0 1115.9 6L16 6a5 5 0 011 9.9M15 13l-3-3m0 0l-3 3m3-3v12"
								/>
							</svg>
							<p className="text-lg font-medium text-gray-700">
								Drag and drop your video here
							</p>
							<p className="text-sm text-gray-500 mt-1">
								or click to browse. MP4, MOV or WebM, up to 500 MB
							</p>
						</>
					) : (
						<>
							<svg
								className="mx-auto h-12 w-12 text-green-500 mb-3"
								fill="none"
								viewBox="0 0 24 24"
								stroke="currentColor"
								aria-hidden="true"
							>
								<path
									strokeLinecap="round"
									strokeLinejoin="round"
									strokeWidth={2}
									d="M5 13l4 4L19 7"
								/>
							</svg>
							<p className="text-lg font-medium text-gray-700 break-all">
								{file.name}
							</p>
							<p className="text-sm text-gray-500 mt-1">
								{formatFileSize(file.size)}
							</p>
						</>
					)}
				</div>
			</button>

			{!isSupported && !error && (
				<div className="mb-6 p-4 bg-yellow-50 border border-yellow-200 rounded-lg text-yellow-700">
					{UNSUPPORTED_BROWSER_MESSAGE}
				</div>
			)}

			{error && (
				<div
					role="alert"
					className="mb-6 p-4 bg-red-50 border border-red-200 rounded-lg text-red-600"
				>
					{error}
				</div>
			)}

			{isCompressing && (
				<div className="mb-6">
					<p className="text-center text-gray-700 mb-2">
						Compressing... {progress}%
					</p>
					<div className="w-full bg-gray-200 rounded-full h-2">
						<div
							className="bg-blue-600 h-2 rounded-full transition-all"
							style={{ width: `${progress}%` }}
						></div>
					</div>
				</div>
			)}

			{result && file && (
				<div className="mb-6 p-5 bg-green-50 border border-green-200 rounded-lg">
					<div className="grid grid-cols-2 gap-3 mb-4 text-center">
						<div className="p-3 bg-white rounded-lg border border-green-100">
							<p className="text-xs text-gray-500">Original</p>
							<p
								className="text-lg font-semibold text-gray-800"
								data-testid="original-size"
							>
								{formatFileSize(file.size)}
							</p>
						</div>
						<div className="p-3 bg-white rounded-lg border border-green-100">
							<p className="text-xs text-gray-500">Compressed</p>
							<p
								className="text-lg font-semibold text-gray-800"
								data-testid="compressed-size"
							>
								{formatFileSize(result.size)}
							</p>
						</div>
					</div>
					<p className="text-green-700 font-medium mb-3">
						{reduction > 0
							? `Your video is ${reduction}% smaller (${result.width}x${result.height} MP4).`
							: "This video is already well compressed, so the new file isn't smaller. Try a lower resolution, or keep the original."}
					</p>
					<video
						src={result.url}
						controls
						className="w-full rounded-lg mb-4 bg-black"
						style={{ maxHeight: "400px" }}
					></video>
					<Button variant="primary" onClick={handleDownload} className="w-full">
						Download MP4
					</Button>
				</div>
			)}

			<div className="flex flex-col sm:flex-row space-y-3 sm:space-y-0 sm:space-x-3">
				{file && !isCompressing && !result && (
					<Button
						variant="primary"
						onClick={compressVideo}
						disabled={!isSupported}
						className="w-full"
					>
						Compress video
					</Button>
				)}

				{(file || result) && (
					<Button
						variant="white"
						onClick={resetCompressor}
						disabled={isCompressing}
						className="w-full"
					>
						{result ? "Compress another video" : "Reset"}
					</Button>
				)}
			</div>

			<div className="mt-8 pt-6 border-t border-gray-200 text-sm text-gray-500 text-center">
				<p>
					This tool works entirely in your browser. Your videos are never
					uploaded to any server.
				</p>
				<p className="mt-2">
					Compressing a screen recording to send it? Cap shares a link the
					moment you stop recording, so there is no large file to send.{" "}
					<Link
						href="/download"
						className="font-semibold text-blue-500 hover:text-blue-600"
					>
						Download Cap
					</Link>
				</p>
			</div>
		</div>
	);
};
