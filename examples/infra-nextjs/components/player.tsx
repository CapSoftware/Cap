"use client";

import { useEffect, useRef, useState } from "react";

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
	const [playingMp4, setPlayingMp4] = useState(false);

	useEffect(() => {
		const video = ref.current;
		if (!video) return;
		let stopped = false;
		let destroyHls = () => {};
		setPlayingMp4(false);

		const startMp4 = (url: string) => {
			video.src = url;
			setPlayingMp4(true);
		};

		const playMp4 = () => {
			const position = video.currentTime;
			const wasPlaying = !video.paused;
			destroyHls();
			if (!mp4Url) return;
			startMp4(mp4Url);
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
					startMp4(mp4Url);
				}
			});
		} else if (mp4Url) {
			startMp4(mp4Url);
		}

		return () => {
			stopped = true;
			destroyHls();
			video.removeEventListener("error", playMp4);
		};
	}, [hlsUrl, mp4Url]);

	// HLS lists the caption tracks in its playlist, so the track elements only
	// get sources when the MP4 plays. A track without a source shows nothing.
	const [firstCaption, ...moreCaptions] = playingMp4 ? captions : [];

	return (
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
			<track
				kind="captions"
				srcLang={firstCaption?.language}
				src={firstCaption?.url}
			/>
			{moreCaptions.map((track) => (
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
