"use client";

import type { Video } from "@cap/web-domain";
import clsx from "clsx";
import Image from "next/image";
import { type RefObject, useEffect, useState } from "react";

interface VideoPreviewGifProps {
	videoId: Video.VideoId;
	videoRef: RefObject<HTMLVideoElement | null>;
	visible: boolean;
	preload?: boolean;
	className?: string;
}

function getPreviewGifSrc(videoId: Video.VideoId) {
	return `/api/video/preview?videoId=${encodeURIComponent(videoId)}&fallback=none`;
}

export function VideoPreviewGif({
	videoId,
	videoRef,
	visible,
	preload = visible,
	className,
}: VideoPreviewGifProps) {
	if (!preload && !visible) return null;

	return (
		<PreviewGifImage
			key={videoId}
			videoId={videoId}
			videoRef={videoRef}
			visible={visible}
			className={className}
		/>
	);
}

function PreviewGifImage({
	videoId,
	videoRef,
	visible,
	className,
}: VideoPreviewGifProps) {
	const [status, setStatus] = useState<"loading" | "loaded" | "error">(
		"loading",
	);

	// Often a few hundred kilobytes and only shown over a loaded video, so it
	// waits for the first frame. "suspend" is a browser that stops before one,
	// to save data: the connection is free then, too.
	const [videoFirst, setVideoFirst] = useState(true);
	useEffect(() => {
		const video = videoRef.current;
		if (!videoFirst || !visible || !video) return;
		const done = () => setVideoFirst(false);
		if (
			video.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA ||
			video.networkState === HTMLMediaElement.NETWORK_IDLE
		) {
			done();
			return;
		}
		const events = ["loadeddata", "canplay", "suspend"];
		for (const event of events) video.addEventListener(event, done);
		return () => {
			for (const event of events) video.removeEventListener(event, done);
		};
	}, [videoFirst, videoRef, visible]);

	if (videoFirst || status === "error") return null;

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
