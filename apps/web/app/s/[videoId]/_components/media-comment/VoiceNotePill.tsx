"use client";

import { AnimatePresence, motion } from "motion/react";
import { useCallback, useEffect, useRef, useState } from "react";
import { commentMediaUrl } from "@/lib/comment-media";
import { watchExpiredMediaSource } from "../media-source-refresh";
import { formatMediaDuration } from "./format-media-duration";
import type { MediaComment } from "./media-comment-types";
import {
	claimPlayback,
	releasePlayback,
	suspendMainVideo,
} from "./media-playback-registry";
import { UploadProgressIndicator } from "./UploadProgressIndicator";
import {
	resolveWaveform,
	WAVEFORM_BAR_COUNT,
	WAVEFORM_BAR_COUNT_COMPACT,
	WaveformBars,
} from "./WaveformBars";

const PlayGlyph = () => (
	<svg
		width="10"
		height="12"
		viewBox="0 0 10 12"
		fill="currentColor"
		aria-hidden="true"
	>
		<path d="M0 1.14c0-.9.98-1.45 1.75-1L9.4 4.7a1.14 1.14 0 0 1 0 1.96L1.75 11.2A1.14 1.14 0 0 1 0 10.22V1.14Z" />
	</svg>
);

const PauseGlyph = () => (
	<svg
		width="10"
		height="12"
		viewBox="0 0 10 12"
		fill="currentColor"
		aria-hidden="true"
	>
		<rect x="0" y="0" width="3.4" height="12" rx="1" />
		<rect x="6.6" y="0" width="3.4" height="12" rx="1" />
	</svg>
);

interface VoiceNotePillProps {
	comment: MediaComment;
	localUrl?: string;
	compact?: boolean;
	className?: string;
}

/**
 * WhatsApp-style voice note: play circle, waveform with played-portion fill,
 * remaining-time label. Playback progress paints via `--p` + `textContent`
 * inside a rAF loop, so no React renders while the note plays.
 */
export const VoiceNotePill = ({
	comment,
	localUrl,
	compact = false,
	className,
}: VoiceNotePillProps) => {
	const [playing, setPlaying] = useState(false);
	const audioRef = useRef<HTMLAudioElement | null>(null);
	const progressRef = useRef<HTMLElement | null>(null);
	const labelRef = useRef<HTMLSpanElement | null>(null);
	const rafRef = useRef(0);

	const barCount = compact ? WAVEFORM_BAR_COUNT_COMPACT : WAVEFORM_BAR_COUNT;
	const peaks = resolveWaveform(
		comment.id,
		comment.mediaMeta?.waveform ?? null,
		barCount,
	);

	const durationOf = useCallback(() => {
		const el = audioRef.current;
		const metaDuration = el?.duration;
		if (metaDuration && Number.isFinite(metaDuration)) return metaDuration;
		return comment.mediaDuration ?? 0;
	}, [comment.mediaDuration]);

	const paint = useCallback(() => {
		const el = audioRef.current;
		if (!el) return;
		const duration = durationOf();
		const fraction = duration > 0 ? el.currentTime / duration : 0;
		progressRef.current?.style.setProperty(
			"--p",
			`${Math.min(100, fraction * 100)}%`,
		);
		if (labelRef.current) {
			const remaining = Math.max(0, duration - el.currentTime);
			const text = formatMediaDuration(remaining);
			if (labelRef.current.textContent !== text)
				labelRef.current.textContent = text;
		}
	}, [durationOf]);

	const stopPainting = useCallback(
		() => cancelAnimationFrame(rafRef.current),
		[],
	);

	const paintLoop = useCallback(() => {
		paint();
		rafRef.current = requestAnimationFrame(paintLoop);
	}, [paint]);

	// The registry's stop: a plain pause that keeps position, so a different
	// card taking over doesn't lose the listener's place in this note.
	const handleRegistryStop = useCallback(() => {
		audioRef.current?.pause();
		stopPainting();
		setPlaying(false);
	}, [stopPainting]);

	const ensureAudio = useCallback(() => {
		if (audioRef.current) return audioRef.current;
		const el = new Audio(
			localUrl ??
				(comment.mediaKey
					? commentMediaUrl(comment.videoId, comment.mediaKey)
					: ""),
		);
		el.preload = "metadata";
		watchExpiredMediaSource(el);
		el.addEventListener("ended", () => {
			stopPainting();
			setPlaying(false);
			el.currentTime = 0;
			progressRef.current?.style.setProperty("--p", "0%");
			if (labelRef.current)
				labelRef.current.textContent = formatMediaDuration(durationOf());
			releasePlayback(el, { resumeMain: true });
		});
		audioRef.current = el;
		return el;
	}, [comment.mediaKey, comment.videoId, durationOf, localUrl, stopPainting]);

	const toggle = useCallback(() => {
		const el = ensureAudio();
		if (playing) {
			// User pause keeps the claim: mid-note is still "their turn", the main
			// video should not snap back.
			el.pause();
			stopPainting();
			setPlaying(false);
			return;
		}
		claimPlayback(el, handleRegistryStop);
		suspendMainVideo();
		void el.play().catch((cause: unknown) => {
			if (cause instanceof DOMException && cause.name === "AbortError") return;
			console.error("Failed to play voice note", cause);
			handleRegistryStop();
			releasePlayback(el, { resumeMain: true });
		});
		setPlaying(true);
		paintLoop();
	}, [ensureAudio, handleRegistryStop, paintLoop, playing, stopPainting]);

	const seek = useCallback(
		(fraction: number) => {
			const el = ensureAudio();
			const duration = durationOf();
			if (duration <= 0) return;
			el.currentTime = fraction * duration;
			paint();
		},
		[durationOf, ensureAudio, paint],
	);

	const nudge = useCallback(
		(seconds: number) => {
			const el = ensureAudio();
			const duration = durationOf();
			if (duration <= 0) return;
			el.currentTime = Math.min(
				duration,
				Math.max(0, el.currentTime + seconds),
			);
			paint();
		},
		[durationOf, ensureAudio, paint],
	);

	useEffect(
		() => () => {
			stopPainting();
			const el = audioRef.current;
			if (!el) return;
			el.pause();
			el.src = "";
			// Unmount ends the interaction outright, so the main video gets its
			// resume if it was owed one.
			releasePlayback(el, { resumeMain: true });
		},
		[stopPainting],
	);

	return (
		<div
			className={`inline-flex h-9 max-w-full items-center gap-2.5 rounded-full bg-app-sunken pl-1 pr-3 text-fg-1 ring-1 ring-app-line ${className ?? ""}`}
		>
			<button
				type="button"
				onClick={toggle}
				onKeyDown={(event) => {
					if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
					// Keep the arrow for this note, not the page's player.
					event.preventDefault();
					event.stopPropagation();
					nudge(event.key === "ArrowRight" ? 5 : -5);
				}}
				aria-label={playing ? "Pause voice note" : "Play voice note"}
				aria-keyshortcuts="ArrowLeft ArrowRight"
				className="hit grid rounded-full transition-opacity duration-150 shrink-0 size-7 place-items-center bg-fg-1 text-app-surface hover:opacity-90 focus-ring"
			>
				<AnimatePresence mode="wait" initial={false}>
					<motion.span
						key={playing ? "pause" : "play"}
						initial={{ scale: 0.8, opacity: 0 }}
						animate={{ scale: 1, opacity: 1 }}
						exit={{ scale: 0.8, opacity: 0 }}
						transition={{ duration: 0.14 }}
						className={playing ? "" : "translate-x-px"}
					>
						{playing ? <PauseGlyph /> : <PlayGlyph />}
					</motion.span>
				</AnimatePresence>
			</button>
			<WaveformBars peaks={peaks} progressRef={progressRef} onSeek={seek} />
			<UploadProgressIndicator commentId={comment.id} variant="inline" />
			<span
				ref={labelRef}
				className="tabular-nums shrink-0 text-micro text-fg-2"
			>
				{formatMediaDuration(comment.mediaDuration)}
			</span>
		</div>
	);
};
