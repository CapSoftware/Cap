"use client";

import type { Video } from "@cap/web-domain";
import clsx from "clsx";
import Image from "next/image";
import { useEffect, useState } from "react";
import { whenPlayable } from "./when-playable";

interface VideoPreviewGifProps {
	videoId: Video.VideoId;
	visible: boolean;
	className?: string;
}

function getPreviewGifSrc(videoId: Video.VideoId) {
	return `/api/video/preview?videoId=${encodeURIComponent(videoId)}&fallback=none`;
}

// Often a few hundred kilobytes and only ever shown over a loaded video, so it
// is not fetched until there is one: earlier, it delays the video on slow lines.
export function VideoPreviewGif({
	videoId,
	visible,
	className,
}: VideoPreviewGifProps) {
	const [playable, setPlayable] = useState(false);

	useEffect(() => {
		let active = true;
		void whenPlayable().then(() => active && setPlayable(true));
		return () => {
			active = false;
		};
	}, []);

	if (!visible || !playable) return null;

	return (
		<PreviewGifImage
			key={videoId}
			videoId={videoId}
			visible={visible}
			className={className}
		/>
	);
}

function PreviewGifImage({
	videoId,
	visible,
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
			loading="eager"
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
