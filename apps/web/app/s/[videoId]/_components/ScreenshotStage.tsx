"use client";

import clsx from "clsx";
import { ImageOff, Maximize2 } from "lucide-react";
import dynamic from "next/dynamic";
import Image from "next/image";
import { useRouter } from "next/navigation";
import { useLayoutEffect, useRef, useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";

const ScreenshotLightbox = dynamic(() => import("./ScreenshotLightbox"), {
	ssr: false,
});

const DESKTOP_MAX_HEIGHT = "clamp(60svh, 100svh - 260px, 75svh)";

type LoadState = "loading" | "ready" | "error";

/**
 * Captures are stored at device pixels. Wide ones are almost always 2x, so
 * they show at the size they had on screen; small crops are never upscaled.
 */
const displayWidth = (width: number) =>
	width >= 1600 ? Math.round(width / 2) : width;

export function ScreenshotStage({
	src,
	alt,
	width,
	height,
}: {
	src?: string | null;
	alt: string;
	width?: number | null;
	height?: number | null;
}) {
	const router = useRouter();
	const [attempt, setAttempt] = useState(0);

	const retry = () => {
		setAttempt((n) => n + 1);
		// Re-mints the signed URL server-side, in case the old one expired.
		router.refresh();
	};

	if (!src) return <ScreenshotUnavailable onRetry={retry} />;

	return (
		<ScreenshotFrame
			key={`${src}#${attempt}`}
			src={src}
			alt={alt}
			width={width}
			height={height}
			onRetry={retry}
		/>
	);
}

function ScreenshotFrame({
	src,
	alt,
	width,
	height,
	onRetry,
}: {
	src: string;
	alt: string;
	width?: number | null;
	height?: number | null;
	onRetry: () => void;
}) {
	const imgRef = useRef<HTMLImageElement | null>(null);
	// Server HTML paints the image as soon as it arrives. Only once hydrated and
	// still waiting does it hide, so it can fade in instead of painting in strips.
	const [state, setState] = useState<LoadState | "idle">("idle");
	const [lightboxOpen, setLightboxOpen] = useState(false);
	const [lightboxMounted, setLightboxMounted] = useState(false);

	useLayoutEffect(() => {
		const img = imgRef.current;
		if (!img) return;
		if (img.complete) {
			setState(img.naturalWidth > 0 ? "ready" : "error");
		} else {
			setState((current) => (current === "idle" ? "loading" : current));
		}
	}, []);

	if (state === "error") return <ScreenshotUnavailable onRetry={onRetry} />;

	const sized = width != null && height != null && width > 0 && height > 0;
	const frameStyle = sized
		? {
				aspectRatio: `${width} / ${height}`,
				width: `min(100%, ${displayWidth(width)}px)`,
				"--capture-max-width": `calc(${DESKTOP_MAX_HEIGHT} * ${width / height})`,
				"--portrait-max-width":
					width < height
						? `calc(max(75svh, 420px) * ${width / height})`
						: undefined,
			}
		: undefined;

	const openLightbox = () => {
		setLightboxMounted(true);
		setLightboxOpen(true);
	};

	return (
		<div className="flex justify-center">
			<button
				type="button"
				aria-label="View full size"
				aria-haspopup="dialog"
				onClick={openLightbox}
				disabled={state === "loading"}
				className={clsx(
					"group relative block cursor-zoom-in rounded-xl shadow-app-md ring-1 ring-app-line focus-ring disabled:cursor-default",
					state === "loading" && "bg-app-sunken",
					sized
						? "max-w-[var(--portrait-max-width,100%)] lg:max-w-[var(--capture-max-width)]"
						: "aspect-video w-full",
				)}
				style={frameStyle}
			>
				<Image
					ref={imgRef}
					src={src}
					alt={alt}
					priority
					unoptimized
					{...(sized
						? {
								width,
								height,
								sizes: "100vw",
							}
						: { fill: true, sizes: "100vw" })}
					onLoad={() => setState("ready")}
					onError={() => setState("error")}
					className={clsx(
						"rounded-xl transition-opacity duration-150 ease-snap motion-reduce:transition-none",
						sized ? "size-full" : "object-contain",
						state === "loading" ? "opacity-0" : "opacity-100",
					)}
				/>
				<span
					aria-hidden
					className={clsx(
						"pointer-events-none absolute right-2 bottom-2 grid size-8 place-items-center rounded-lg bg-black/50 text-white opacity-0 transition-opacity duration-150 ease-snap group-hover:opacity-100 group-focus-visible:opacity-100 motion-reduce:transition-none [@media(hover:none)]:opacity-100",
						state === "loading" && "hidden",
					)}
				>
					<Icon icon={Maximize2} size={16} />
				</span>
			</button>
			{lightboxMounted && (
				<ScreenshotLightbox
					open={lightboxOpen}
					onOpenChange={setLightboxOpen}
					src={src}
					alt={alt}
				/>
			)}
		</div>
	);
}

function ScreenshotUnavailable({ onRetry }: { onRetry: () => void }) {
	return (
		<output className="flex aspect-video w-full flex-col items-center justify-center rounded-xl bg-app-sunken px-6 text-center">
			<Icon icon={ImageOff} size={20} className="text-fg-3" />
			<p className="mt-3 font-medium text-ui text-fg-1">
				This screenshot didn't load
			</p>
			<p className="mt-1 text-caption text-fg-2">Refresh to try again.</p>
			<AppButton
				variant="secondary"
				className="mt-4 max-sm:h-10"
				onClick={onRetry}
			>
				Refresh
			</AppButton>
		</output>
	);
}
