"use client";

import { useEffect, useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import {
	MediaPlayer,
	MediaPlayerControls,
	MediaPlayerControlsOverlay,
	MediaPlayerPlay,
	MediaPlayerPlaybackSpeed,
	MediaPlayerSeek,
	MediaPlayerTime,
	MediaPlayerVideo,
	MediaPlayerVolume,
} from "../../video/media-player";
import { formatClock } from "../timeline-format";

/**
 * Stop → review → send or retake. A real (mini) player, not a silent loop:
 * checking the take means scrubbing it and hearing it, so the preview gets
 * the share player's own seek/volume/speed controls, always visible (no
 * autoHide — a review surface shouldn't make you hunt for the bar).
 */
export function MediaPreviewPanel({
	blob,
	durationSeconds,
	timestamp,
	onSend,
	onDiscard,
}: {
	blob: Blob;
	durationSeconds: number;
	timestamp: number;
	onSend: () => void;
	onDiscard: () => void;
}) {
	// Created in an effect, not useMemo: the memo survives StrictMode's
	// mount→cleanup→remount cycle but the cleanup's revoke does not — the
	// remount kept a revoked URL and the preview rendered black (send still
	// worked; the upload uses the blob, not the URL).
	const [previewUrl, setPreviewUrl] = useState<string | null>(null);
	useEffect(() => {
		const url = URL.createObjectURL(blob);
		setPreviewUrl(url);
		return () => URL.revokeObjectURL(url);
	}, [blob]);

	return (
		<div className="rounded-xl border border-app-line bg-app-surface shadow-app-md flex w-96 max-w-full flex-col gap-2 p-2.5">
			<div className="relative aspect-video w-full overflow-hidden rounded-lg bg-app-sunken">
				{previewUrl && (
					<MediaPlayer
						label="Recording preview"
						className="size-full rounded-xl bg-black"
					>
						<MediaPlayerVideo
							src={previewUrl}
							autoPlay
							playsInline
							className="size-full object-contain"
						/>
						<MediaPlayerControls className="flex-col items-start gap-1.5">
							<MediaPlayerControlsOverlay className="rounded-b-xl" />
							<MediaPlayerSeek fallbackDuration={durationSeconds} />
							<div className="flex w-full items-center gap-1.5">
								<MediaPlayerPlay />
								<MediaPlayerVolume expandable />
								<MediaPlayerTime fallbackDuration={durationSeconds} />
								<div className="flex-1" />
								<MediaPlayerPlaybackSpeed />
							</div>
						</MediaPlayerControls>
					</MediaPlayer>
				)}
			</div>
			<div className="flex items-center gap-1.5">
				{timestamp > 0 && (
					<span className="inline-flex h-5 items-center rounded-md bg-app-sunken px-1.5 text-micro tabular-nums text-fg-2">
						{formatClock(timestamp)}
					</span>
				)}
				<div className="flex-1" />
				<AppButton variant="ghost" size="sm" onClick={onDiscard}>
					Retake
				</AppButton>
				<AppButton variant="primary" size="sm" onClick={onSend}>
					Send
				</AppButton>
			</div>
		</div>
	);
}
