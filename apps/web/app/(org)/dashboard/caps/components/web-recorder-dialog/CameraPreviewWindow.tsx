"use client";

import { LoadingSpinner } from "@cap/ui";
import clsx from "clsx";
import {
	Circle,
	FlipHorizontal,
	Maximize2,
	PictureInPicture2,
	RectangleHorizontal,
	Square,
	X,
} from "lucide-react";
import {
	forwardRef,
	useCallback,
	useEffect,
	useImperativeHandle,
	useMemo,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";

type CameraPreviewSize = "sm" | "lg";
type CameraPreviewShape = "round" | "square" | "full";
type VideoDimensions = {
	width: number;
	height: number;
};
type AutoPictureInPictureDocument = Document & {
	autoPictureInPictureEnabled?: boolean;
};
type AutoPictureInPictureVideo = HTMLVideoElement & {
	autoPictureInPicture?: boolean;
};

export type CameraFloatState =
	| "unsupported"
	| "starting"
	| "ready"
	| "floating";

const WINDOW_PADDING = 20;
const BAR_HEIGHT = 52;
const FLOATING_CHIP_WIDTH = 248;
const FLOATING_CHIP_HEIGHT = 48;

const getPreviewMetrics = (
	previewSize: CameraPreviewSize,
	previewShape: CameraPreviewShape,
	dimensions: VideoDimensions | null,
) => {
	const base = previewSize === "sm" ? 230 : 400;

	if (!dimensions || dimensions.height === 0) {
		return {
			base,
			width: base,
			height: base,
			aspectRatio: 1,
		};
	}

	const aspectRatio = dimensions.width / dimensions.height;

	if (previewShape !== "full") {
		return {
			base,
			width: base,
			height: base,
			aspectRatio,
		};
	}

	if (aspectRatio >= 1) {
		return {
			base,
			width: base * aspectRatio,
			height: base,
			aspectRatio,
		};
	}

	return {
		base,
		width: base,
		height: base / aspectRatio,
		aspectRatio,
	};
};

type DocumentPictureInPicture = {
	requestWindow(options?: { width?: number; height?: number }): Promise<Window>;
};

// Chrome draws the site's address over the top of a video picture-in-picture
// window and pages cannot hide it. A document picture-in-picture window puts
// the address in its own title bar instead, so it never covers the camera.
const getDocumentPictureInPicture = () =>
	typeof window === "undefined"
		? null
		: ((
				window as Window & {
					documentPictureInPicture?: DocumentPictureInPicture;
				}
			).documentPictureInPicture ?? null);

const isVideoPictureInPictureAvailable = () =>
	typeof document !== "undefined" &&
	document.pictureInPictureEnabled === true &&
	typeof HTMLVideoElement !== "undefined" &&
	typeof HTMLVideoElement.prototype.requestPictureInPicture === "function";

export const floatsInDocumentWindow = () =>
	getDocumentPictureInPicture() !== null;

export const isPictureInPictureAvailable = () =>
	getDocumentPictureInPicture() !== null || isVideoPictureInPictureAvailable();

const FLOATING_WINDOW_SIZE = 300;

const floatingWindowSize = (
	shape: CameraPreviewShape,
	dimensions: VideoDimensions | null,
) => {
	if (shape !== "full" || !dimensions || dimensions.height === 0) {
		return { width: FLOATING_WINDOW_SIZE, height: FLOATING_WINDOW_SIZE };
	}
	const aspectRatio = dimensions.width / dimensions.height;
	return aspectRatio >= 1
		? {
				width: Math.round(FLOATING_WINDOW_SIZE * aspectRatio),
				height: FLOATING_WINDOW_SIZE,
			}
		: {
				width: FLOATING_WINDOW_SIZE,
				height: Math.round(FLOATING_WINDOW_SIZE / aspectRatio),
			};
};

export interface CameraPreviewWindowHandle {
	stopStream: () => void;
	float: () => void;
}

interface CameraPreviewWindowProps {
	cameraId: string;
	onClose: () => void;
	stream?: MediaStream | null;
	floatEnabled?: boolean;
	onFloatStateChange?: (state: CameraFloatState) => void;
}

export const CameraPreviewWindow = forwardRef<
	CameraPreviewWindowHandle,
	CameraPreviewWindowProps
>((props, ref) => {
	const {
		cameraId,
		onClose,
		stream = null,
		floatEnabled = false,
		onFloatStateChange,
	} = props;
	const [size, setSize] = useState<CameraPreviewSize>("sm");
	const [shape, setShape] = useState<CameraPreviewShape>("round");
	const [mirrored, setMirrored] = useState(false);
	const [position, setPosition] = useState<{ x: number; y: number } | null>(
		null,
	);
	const [isDragging, setIsDragging] = useState(false);
	const [dragStart, setDragStart] = useState({ x: 0, y: 0 });
	const videoRef = useRef<HTMLVideoElement>(null);
	const streamRef = useRef<MediaStream | null>(null);
	const containerRef = useRef<HTMLDivElement>(null);
	const [videoDimensions, setVideoDimensions] =
		useState<VideoDimensions | null>(null);
	const [mounted, setMounted] = useState(false);
	const [isInPictureInPicture, setIsInPictureInPicture] = useState(false);
	const floatDeclinedRef = useRef(false);
	const pipWindowRef = useRef<Window | null>(null);
	const pipVideoRef = useRef<HTMLVideoElement | null>(null);
	const shapeRef = useRef(shape);
	shapeRef.current = shape;
	const mirroredRef = useRef(mirrored);
	mirroredRef.current = mirrored;
	const videoDimensionsRef = useRef(videoDimensions);
	videoDimensionsRef.current = videoDimensions;
	const pictureInPictureSupported = useMemo(isPictureInPictureAvailable, []);
	const canUseAutoPiPAttribute = useMemo(() => {
		if (
			typeof document === "undefined" ||
			typeof HTMLVideoElement === "undefined"
		) {
			return false;
		}

		const doc = document as AutoPictureInPictureDocument;
		const autoPiPAllowed =
			typeof doc.autoPictureInPictureEnabled === "boolean"
				? doc.autoPictureInPictureEnabled
				: true;

		if (!doc.pictureInPictureEnabled || !autoPiPAllowed) {
			return false;
		}

		const proto = HTMLVideoElement.prototype as unknown as {
			autoPictureInPicture?: boolean;
		};

		return "autoPictureInPicture" in proto;
	}, []);

	const ownsStreamRef = useRef(false);
	const expectedExitRef = useRef(false);
	const releaseStream = useCallback(() => {
		if (streamRef.current && ownsStreamRef.current) {
			streamRef.current.getTracks().forEach((track) => {
				track.stop();
			});
		}
		streamRef.current = null;
		ownsStreamRef.current = false;
	}, []);
	const stopStream = useCallback(() => {
		releaseStream();
		if (videoRef.current) {
			videoRef.current.srcObject = null;
		}
	}, [releaseStream]);
	const detachVideoRef = useRef<(() => void) | null>(null);
	const attachVideo = useCallback((element: HTMLVideoElement | null) => {
		detachVideoRef.current?.();
		detachVideoRef.current = null;
		videoRef.current = element;
		if (!element) return;
		if (streamRef.current && element.srcObject !== streamRef.current) {
			element.srcObject = streamRef.current;
		}

		const handlePipEnter = () => {
			setIsInPictureInPicture(true);
		};
		const handlePipLeave = () => {
			if (!expectedExitRef.current) floatDeclinedRef.current = true;
			expectedExitRef.current = false;
			setIsInPictureInPicture(false);
			if (element.paused && element.srcObject) {
				element.play().catch(() => {});
			}
		};
		const handlePause = () => {
			if (document.pictureInPictureElement === element && element.srcObject) {
				element.play().catch(() => {});
			}
		};
		element.addEventListener("enterpictureinpicture", handlePipEnter);
		element.addEventListener("leavepictureinpicture", handlePipLeave);
		element.addEventListener("pause", handlePause);
		detachVideoRef.current = () => {
			element.removeEventListener("enterpictureinpicture", handlePipEnter);
			element.removeEventListener("leavepictureinpicture", handlePipLeave);
			element.removeEventListener("pause", handlePause);
		};
	}, []);

	const showInFloatingWindow = useCallback((pipWindow: Window) => {
		const doc = pipWindow.document;
		doc.title = "Camera";
		doc.documentElement.style.background = "#000";
		doc.body.style.margin = "0";
		doc.body.style.overflow = "hidden";
		doc.body.style.background = "#000";
		const video = doc.createElement("video");
		video.muted = true;
		video.autoplay = true;
		video.playsInline = true;
		video.disablePictureInPicture = true;
		Object.assign(video.style, {
			position: "fixed",
			inset: "0",
			width: "100%",
			height: "100%",
			objectFit: "cover",
			transform: mirroredRef.current ? "scaleX(-1)" : "none",
		});
		video.srcObject = streamRef.current;
		doc.body.append(video);
		video.play().catch(() => {});
		pipVideoRef.current = video;
		pipWindowRef.current = pipWindow;
		setIsInPictureInPicture(true);
		pipWindow.addEventListener(
			"pagehide",
			() => {
				if (pipWindowRef.current !== pipWindow) return;
				pipWindowRef.current = null;
				pipVideoRef.current = null;
				if (!expectedExitRef.current) floatDeclinedRef.current = true;
				expectedExitRef.current = false;
				setIsInPictureInPicture(false);
			},
			{ once: true },
		);
	}, []);

	const requestFloat = useCallback(() => {
		const video = videoRef.current;
		if (
			!video ||
			!pictureInPictureSupported ||
			pipWindowRef.current ||
			document.pictureInPictureElement === video ||
			video.readyState < HTMLMediaElement.HAVE_METADATA
		) {
			return;
		}

		const documentPictureInPicture = getDocumentPictureInPicture();
		if (documentPictureInPicture) {
			documentPictureInPicture
				.requestWindow(
					floatingWindowSize(shapeRef.current, videoDimensionsRef.current),
				)
				.then((pipWindow) => {
					if (!videoRef.current) {
						pipWindow.close();
						return;
					}
					showInFloatingWindow(pipWindow);
				})
				.catch((error: unknown) => {
					if (
						!(error instanceof DOMException && error.name === "NotAllowedError")
					) {
						console.error("Failed to float the camera", error);
					}
				});
			return;
		}

		video.requestPictureInPicture().catch((error: unknown) => {
			if (
				!(error instanceof DOMException && error.name === "NotAllowedError")
			) {
				console.error("Failed to float the camera", error);
			}
		});
	}, [pictureInPictureSupported, showInFloatingWindow]);

	const stopFloating = useCallback((expected: boolean) => {
		const pipWindow = pipWindowRef.current;
		if (pipWindow) {
			expectedExitRef.current = expected;
			pipWindow.close();
			return;
		}
		if (
			videoRef.current &&
			document.pictureInPictureElement === videoRef.current
		) {
			expectedExitRef.current = expected;
			document.exitPictureInPicture().catch(() => {
				expectedExitRef.current = false;
			});
		}
	}, []);

	const float = useCallback(() => {
		floatDeclinedRef.current = false;
		requestFloat();
	}, [requestFloat]);

	useImperativeHandle(
		ref,
		() => ({
			stopStream,
			float,
		}),
		[stopStream, float],
	);

	useEffect(() => {
		if (!canUseAutoPiPAttribute) {
			return;
		}

		let rafId: number | null = null;
		let pipVideo: AutoPictureInPictureVideo | null = null;
		let disposed = false;

		const attachAttribute = () => {
			if (disposed) return;

			const maybeVideo = videoRef.current as AutoPictureInPictureVideo | null;
			if (!maybeVideo) {
				rafId = requestAnimationFrame(attachAttribute);
				return;
			}

			pipVideo = maybeVideo;
			pipVideo.autoPictureInPicture = true;
		};

		attachAttribute();

		return () => {
			disposed = true;
			if (rafId !== null) {
				cancelAnimationFrame(rafId);
			}
			if (pipVideo) {
				pipVideo.autoPictureInPicture = false;
			}
		};
	}, [canUseAutoPiPAttribute]);

	useEffect(() => {
		setMounted(true);
		return () => {
			setMounted(false);
		};
	}, []);

	useEffect(() => {
		let cancelled = false;
		floatDeclinedRef.current = false;
		setVideoDimensions(null);
		if (stream) {
			streamRef.current = stream;
			ownsStreamRef.current = false;
			if (videoRef.current) videoRef.current.srcObject = stream;
			if (pipVideoRef.current) pipVideoRef.current.srcObject = stream;
			return releaseStream;
		}
		const startCamera = async () => {
			try {
				const acquired = await navigator.mediaDevices.getUserMedia({
					video: {
						deviceId: { exact: cameraId },
					},
				});
				if (cancelled) {
					for (const track of acquired.getTracks()) track.stop();
					return;
				}

				streamRef.current = acquired;
				ownsStreamRef.current = true;

				if (videoRef.current) {
					videoRef.current.srcObject = acquired;
				}
				if (pipVideoRef.current) {
					pipVideoRef.current.srcObject = acquired;
				}
			} catch (err) {
				console.error("Failed to start camera", err);
			}
		};

		startCamera();

		return () => {
			cancelled = true;
			releaseStream();
		};
	}, [cameraId, stream, releaseStream]);

	const floatState: CameraFloatState = !pictureInPictureSupported
		? "unsupported"
		: isInPictureInPicture
			? "floating"
			: videoDimensions
				? "ready"
				: "starting";

	useEffect(() => {
		onFloatStateChange?.(floatState);
	}, [floatState, onFloatStateChange]);

	useEffect(() => {
		if (!floatEnabled || !videoDimensions || floatDeclinedRef.current) return;
		const userActivation =
			typeof navigator === "undefined" ? undefined : navigator.userActivation;
		if (userActivation && !userActivation.isActive) return;
		requestFloat();
	}, [floatEnabled, videoDimensions, requestFloat]);

	useEffect(() => {
		if (floatEnabled || !isInPictureInPicture) return;
		stopFloating(true);
	}, [floatEnabled, isInPictureInPicture, stopFloating]);

	useEffect(() => {
		if (!pipVideoRef.current) return;
		pipVideoRef.current.style.transform = mirrored ? "scaleX(-1)" : "none";
	}, [mirrored]);

	useEffect(() => {
		if (!floatEnabled || !pictureInPictureSupported) return;
		const mediaSession =
			typeof navigator === "undefined" ? undefined : navigator.mediaSession;
		if (!mediaSession) return;
		const action = "enterpictureinpicture" as MediaSessionAction;
		try {
			mediaSession.setActionHandler(action, () => {
				if (!floatDeclinedRef.current) requestFloat();
			});
		} catch {
			return;
		}
		return () => {
			try {
				mediaSession.setActionHandler(action, null);
			} catch {}
		};
	}, [floatEnabled, pictureInPictureSupported, requestFloat]);

	useEffect(() => {
		const metrics = getPreviewMetrics(size, shape, videoDimensions);

		if (typeof window === "undefined") {
			return;
		}

		const width = isInPictureInPicture ? FLOATING_CHIP_WIDTH : metrics.width;
		const totalHeight = isInPictureInPicture
			? FLOATING_CHIP_HEIGHT
			: metrics.height + BAR_HEIGHT;
		const maxX = Math.max(0, window.innerWidth - width);
		const maxY = Math.max(0, window.innerHeight - totalHeight);

		setPosition((prev) => {
			const defaultX = window.innerWidth - width - WINDOW_PADDING;
			const defaultY = window.innerHeight - totalHeight - WINDOW_PADDING;
			const nextX = prev?.x ?? defaultX;
			const nextY = prev?.y ?? defaultY;

			return {
				x: Math.max(0, Math.min(nextX, maxX)),
				y: Math.max(0, Math.min(nextY, maxY)),
			};
		});
	}, [size, shape, videoDimensions, isInPictureInPicture]);

	const handleMouseDown = useCallback(
		(e: React.MouseEvent) => {
			if ((e.target as HTMLElement).closest("[data-controls]")) {
				return;
			}
			e.stopPropagation();
			e.preventDefault();
			setIsDragging(true);
			setDragStart({
				x: e.clientX - (position?.x || 0),
				y: e.clientY - (position?.y || 0),
			});
		},
		[position],
	);

	const handleMouseMove = useCallback(
		(e: MouseEvent) => {
			if (!isDragging) return;

			const newX = e.clientX - dragStart.x;
			const newY = e.clientY - dragStart.y;

			const metrics = getPreviewMetrics(size, shape, videoDimensions);
			const width = isInPictureInPicture ? FLOATING_CHIP_WIDTH : metrics.width;
			const totalHeight = isInPictureInPicture
				? FLOATING_CHIP_HEIGHT
				: metrics.height + BAR_HEIGHT;
			const maxX = Math.max(0, window.innerWidth - width);
			const maxY = Math.max(0, window.innerHeight - totalHeight);

			setPosition({
				x: Math.max(0, Math.min(newX, maxX)),
				y: Math.max(0, Math.min(newY, maxY)),
			});
		},
		[isDragging, dragStart, size, shape, videoDimensions, isInPictureInPicture],
	);

	const handleMouseUp = useCallback(() => {
		setIsDragging(false);
	}, []);

	useEffect(() => {
		if (isDragging) {
			window.addEventListener("mousemove", handleMouseMove);
			window.addEventListener("mouseup", handleMouseUp);
			return () => {
				window.removeEventListener("mousemove", handleMouseMove);
				window.removeEventListener("mouseup", handleMouseUp);
			};
		}
	}, [isDragging, handleMouseMove, handleMouseUp]);

	const handleClose = useCallback(() => {
		stopFloating(true);
		onClose();
	}, [onClose, stopFloating]);

	const handleTogglePictureInPicture = useCallback(() => {
		const video = videoRef.current;
		if (!video || !pictureInPictureSupported) return;

		if (pipWindowRef.current || document.pictureInPictureElement === video) {
			floatDeclinedRef.current = true;
			stopFloating(true);
			return;
		}

		float();
	}, [pictureInPictureSupported, float, stopFloating]);

	useEffect(() => {
		return () => {
			pipWindowRef.current?.close();
			if (
				typeof document !== "undefined" &&
				videoRef.current &&
				document.pictureInPictureElement === videoRef.current
			) {
				document.exitPictureInPicture().catch((err) => {
					console.error("Failed to exit Picture-in-Picture on cleanup", err);
				});
			}
		};
	}, []);

	if (!mounted || !position) {
		return null;
	}

	const floating = isInPictureInPicture;
	const metrics = getPreviewMetrics(size, shape, videoDimensions);
	const containerWidth = floating ? FLOATING_CHIP_WIDTH : metrics.width;
	const containerHeight = floating
		? FLOATING_CHIP_HEIGHT
		: metrics.height + BAR_HEIGHT;
	const videoStyle = videoDimensions
		? {
				transform: mirrored ? "scaleX(-1)" : "scaleX(1)",
				opacity: floating ? 0 : 1,
			}
		: { opacity: 0 };

	const borderRadius = floating
		? "9999px"
		: shape === "round"
			? "9999px"
			: size === "sm"
				? "3rem"
				: "4rem";

	return createPortal(
		<div
			ref={containerRef}
			data-camera-preview
			className="fixed z-[600] group cursor-move pointer-events-auto select-none"
			role="dialog"
			aria-label="Camera"
			style={{
				left: `${position.x}px`,
				top: `${position.y}px`,
				width: `${containerWidth}px`,
				height: `${containerHeight}px`,
				borderRadius,
			}}
			onMouseDown={(e) => {
				e.stopPropagation();
				e.preventDefault();
				handleMouseDown(e);
			}}
		>
			<div
				className={clsx(
					"flex relative w-full h-full cursor-move",
					floating
						? "flex-row items-center gap-2.5 pl-2 pr-1.5 rounded-full border border-gray-4 bg-gray-1 text-gray-12 shadow-[0_8px_30px_rgba(0,0,0,0.18)]"
						: "flex-col",
				)}
				style={{ borderRadius }}
			>
				{floating ? (
					<div className="order-2 flex flex-1 items-center gap-2 min-w-0">
						<span className="flex-1 truncate text-[0.8125rem] font-medium">
							Camera floating
						</span>
						<button
							type="button"
							data-controls
							onMouseDown={(e) => e.stopPropagation()}
							onClick={(e) => {
								e.stopPropagation();
								handleTogglePictureInPicture();
							}}
							className="h-8 px-3 rounded-full text-[0.8125rem] font-medium text-gray-11 hover:text-gray-12 hover:bg-gray-3 transition-colors"
						>
							Bring back
						</button>
					</div>
				) : (
					<div className="h-13">
						<div className="flex flex-row justify-center items-center">
							<div
								data-controls
								className="flex flex-row gap-[0.25rem] p-[0.25rem] opacity-0 group-hover:opacity-100 translate-y-2 group-hover:translate-y-0 rounded-xl transition-[opacity,transform] bg-gray-1 border border-white-transparent-20 text-gray-10 pointer-events-auto"
								role="toolbar"
								aria-label="Camera preview controls"
								onMouseDown={(e) => e.stopPropagation()}
								onClick={(e) => e.stopPropagation()}
								onKeyDown={(e) => {
									if (e.key === "Escape") {
										e.stopPropagation();
										handleClose();
									}
								}}
							>
								{!stream && (
									<button
										type="button"
										aria-label="Turn off camera"
										onClick={(e) => {
											e.stopPropagation();
											handleClose();
										}}
										className="p-2 rounded-lg data-pressed:bg-gray-3 data-pressed:text-gray-12 hover:bg-gray-3 hover:text-gray-12"
									>
										<X className="size-5.5" />
									</button>
								)}
								<button
									type="button"
									aria-label="Change size"
									onClick={(e) => {
										e.stopPropagation();
										setSize((s) => (s === "sm" ? "lg" : "sm"));
									}}
									className={clsx(
										"p-2 rounded-lg data-pressed:bg-gray-3 data-pressed:text-gray-12 hover:bg-gray-3 hover:text-gray-12",
										size === "lg" && "bg-gray-3 text-gray-12",
									)}
								>
									<Maximize2 className="size-5.5" />
								</button>
								<button
									type="button"
									aria-label="Change shape"
									onClick={(e) => {
										e.stopPropagation();
										setShape((s) =>
											s === "round"
												? "square"
												: s === "square"
													? "full"
													: "round",
										);
									}}
									className={clsx(
										"p-2 rounded-lg data-pressed:bg-gray-3 data-pressed:text-gray-12 hover:bg-gray-3 hover:text-gray-12",
										shape !== "round" && "bg-gray-3 text-gray-12",
									)}
								>
									{shape === "round" && <Circle className="size-5.5" />}
									{shape === "square" && <Square className="size-5.5" />}
									{shape === "full" && (
										<RectangleHorizontal className="size-5.5" />
									)}
								</button>
								<button
									type="button"
									aria-label="Mirror camera"
									onClick={(e) => {
										e.stopPropagation();
										setMirrored((m) => !m);
									}}
									className={clsx(
										"p-2 rounded-lg data-pressed:bg-gray-3 data-pressed:text-gray-12 hover:bg-gray-3 hover:text-gray-12",
										mirrored && "bg-gray-3 text-gray-12",
									)}
								>
									<FlipHorizontal className="size-5.5" />
								</button>
								{pictureInPictureSupported && !stream && (
									<button
										type="button"
										aria-label="Float camera over other windows"
										onClick={(e) => {
											e.stopPropagation();
											handleTogglePictureInPicture();
										}}
										className="p-2 rounded-lg data-pressed:bg-gray-3 data-pressed:text-gray-12 hover:bg-gray-3 hover:text-gray-12"
									>
										<PictureInPicture2 className="size-5.5" />
									</button>
								)}
							</div>
						</div>
					</div>
				)}

				<div
					className={clsx(
						"relative overflow-hidden border-none bg-black text-gray-12",
						floating
							? "order-1 shrink-0 rounded-full"
							: shape === "round"
								? "rounded-full shadow-lg"
								: "rounded-3xl shadow-lg",
					)}
					style={
						floating
							? { width: "32px", height: "32px" }
							: {
									width: `${metrics.width}px`,
									height: `${metrics.height}px`,
								}
					}
				>
					<video
						ref={attachVideo}
						autoPlay
						playsInline
						muted
						disablePictureInPicture={false}
						controlsList="nodownload nofullscreen noremoteplayback"
						className={clsx(
							"absolute inset-0 w-full h-full object-cover pointer-events-none",
							floating || shape === "round" ? "rounded-full" : "rounded-3xl",
						)}
						style={videoStyle}
						onLoadedMetadata={() => {
							if (videoRef.current) {
								const width = videoRef.current.videoWidth;
								const height = videoRef.current.videoHeight;

								if (width > 0 && height > 0) {
									setVideoDimensions({
										width,
										height,
									});
								}
							}
						}}
					/>
					{floating ? (
						<div className="absolute inset-0 flex items-center justify-center bg-blue-9 text-white">
							<PictureInPicture2 className="size-4" aria-hidden />
						</div>
					) : (
						!videoDimensions && (
							<div className="absolute inset-0 flex items-center justify-center">
								<LoadingSpinner size={32} themeColors />
							</div>
						)
					)}
				</div>
			</div>
		</div>,
		document.body,
	);
});

CameraPreviewWindow.displayName = "CameraPreviewWindow";
