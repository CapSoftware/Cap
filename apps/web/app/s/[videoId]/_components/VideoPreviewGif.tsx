"use client";

import type { Video } from "@cap/web-domain";
import clsx from "clsx";
import Image from "next/image";
import { useState } from "react";

interface VideoPreviewGifProps {
	videoId: Video.VideoId;
	visible: boolean;
	preload?: boolean;
	/**
	 * Rest on the decoded first frame and show the preview only while a mouse
	 * is over the player, faded under the control scrim.
	 */
	hoverOnly?: boolean;
	className?: string;
}

function getPreviewGifSrc(videoId: Video.VideoId) {
	return `/api/video/preview?videoId=${encodeURIComponent(videoId)}&fallback=none`;
}

export function VideoPreviewGif({
	videoId,
	visible,
	preload = visible,
	hoverOnly = false,
	className,
}: VideoPreviewGifProps) {
	if (!preload && !visible) return null;

	return (
		<PreviewGifImage
			key={videoId}
			videoId={videoId}
			visible={visible}
			hoverOnly={hoverOnly}
			className={className}
		/>
	);
}

function PreviewGifImage({
	videoId,
	visible,
	hoverOnly,
	className,
}: VideoPreviewGifProps) {
	const [status, setStatus] = useState<"loading" | "loaded" | "error">(
		"loading",
	);

	if (status === "error") return null;

	return (
		<Image
			src={getPreviewGifSrc(videoId)}
			alt=""
			aria-hidden="true"
			unoptimized
			fill
			sizes="(max-width: 768px) 100vw, 75vw"
			loading={hoverOnly ? "lazy" : "eager"}
			fetchPriority={hoverOnly ? "low" : "high"}
			draggable={false}
			className={clsx(
				"object-contain absolute inset-0 z-[5] w-full h-full pointer-events-none",
				hoverOnly
					? clsx(
							"opacity-0 transition-opacity duration-150 ease-snap",
							visible &&
								status === "loaded" &&
								"[@media(hover:hover)]:[[data-slot=media-player]:hover_&]:opacity-60",
						)
					: clsx(
							"transition-opacity duration-200",
							visible && status === "loaded" ? "opacity-100" : "opacity-0",
						),
				className,
			)}
			onLoad={() => setStatus("loaded")}
			onError={() => setStatus("error")}
		/>
	);
}

export function VideoPoster({
	src,
	visible,
}: {
	src: string;
	visible: boolean;
}) {
	return (
		<Image
			src={src}
			alt=""
			aria-hidden="true"
			unoptimized
			fill
			sizes="(max-width: 768px) 100vw, 75vw"
			loading="eager"
			fetchPriority="high"
			draggable={false}
			className={clsx(
				"object-contain absolute inset-0 z-[5] w-full h-full bg-black pointer-events-none transition-opacity duration-200",
				visible ? "opacity-100" : "opacity-0",
			)}
		/>
	);
}
