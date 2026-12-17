"use client";

import { useEffect, useRef } from "react";

type Props = {
	hlsUrl: string | null;
	mp4Url: string | null;
	posterUrl: string | null;
	width: number | null;
	height: number | null;
	captions: { language: string; url: string }[];
};

export function Player({
	hlsUrl,
	mp4Url,
	posterUrl,
	width,
	height,
	captions,
}: Props) {
	const ref = useRef<HTMLVideoElement>(null);

	useEffect(() => {
		const video = ref.current;
		if (!video) return;
		let stopped = false;
		let destroyHls = () => {};

		const playMp4 = () => {
			const position = video.currentTime;
			const wasPlaying = !video.paused;
			destroyHls();
			if (!mp4Url) return;
			video.src = mp4Url;
			video.currentTime = position;
			if (wasPlaying) video.play().catch(() => {});
		};

		if (hlsUrl) {
			import("hls.js").then(({ default: Hls }) => {
				if (stopped) return;
				if (Hls.isSupported()) {
					const hls = new Hls({ capLevelToPlayerSize: true });
					destroyHls = () => {
						hls.destroy();
						destroyHls = () => {};
					};
					hls.on(Hls.Events.ERROR, (_event, data) => {
						if (data.fatal || data.response?.code === 403) playMp4();
					});
					hls.loadSource(hlsUrl);
					hls.attachMedia(video);
				} else if (video.canPlayType("application/vnd.apple.mpegurl")) {
					video.src = hlsUrl;
					video.addEventListener("error", playMp4, { once: true });
				} else if (mp4Url) {
					video.src = mp4Url;
				}
			});
		} else if (mp4Url) {
			video.src = mp4Url;
		}

		return () => {
			stopped = true;
			destroyHls();
			video.removeEventListener("error", playMp4);
		};
	}, [hlsUrl, mp4Url]);

	return (
		// biome-ignore lint/a11y/useMediaCaption: HLS lists the caption tracks in its playlist, and the MP4 gets them from the tracks below
		<video
			ref={ref}
			className="player"
			controls
			playsInline
			crossOrigin="anonymous"
			poster={posterUrl ?? undefined}
			style={
				width && height ? { aspectRatio: `${width} / ${height}` } : undefined
			}
		>
			{hlsUrl
				? null
				: captions.map((track) => (
						<track
							key={track.language}
							kind="captions"
							srcLang={track.language}
							src={track.url}
						/>
					))}
		</video>
	);
}
