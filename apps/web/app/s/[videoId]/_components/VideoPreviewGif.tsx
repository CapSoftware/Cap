"use client";

import type { Video } from "@cap/web-domain";
import clsx from "clsx";
import Image from "next/image";
import { useEffect, useState } from "react";

interface VideoPreviewGifProps {
	videoId: Video.VideoId;
	visible: boolean;
	preload?: boolean;
	className?: string;
}

function getPreviewGifSrc(videoId: Video.VideoId) {
	return `/api/video/preview?videoId=${encodeURIComponent(videoId)}&fallback=none`;
}

export function VideoPreviewGif(props: VideoPreviewGifProps) {
	return <PreviewGifImage key={props.videoId} {...props} />;
}

function PreviewGifImage({
	videoId,
	visible,
	preload = visible,
	className,
}: VideoPreviewGifProps) {
	const [status, setStatus] = useState<"loading" | "loaded" | "error">(
		"loading",
	);
	const [hasBeenVisible, setHasBeenVisible] = useState(visible);

	useEffect(() => {
		if (visible) setHasBeenVisible(true);
	}, [visible]);

	if (!visible && !(preload && hasBeenVisible)) return null;
	if (status === "error") return null;

	return (
		<Image
			src={getPreviewGifSrc(videoId)}
			alt=""
			aria-hidden="true"
			unoptimized
			fill
			sizes="(max-width: 768px) 100vw, 75vw"
			loading="lazy"
			fetchPriority="low"
			draggable={false}
			className={clsx(
				"object-contain absolute inset-0 z-[5] w-full h-full pointer-events-none transition-opacity duration-200",
				visible && status === "loaded" ? "opacity-100" : "opacity-0",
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
