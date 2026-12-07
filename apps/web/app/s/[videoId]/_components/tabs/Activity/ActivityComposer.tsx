"use client";

import type { Video } from "@cap/web-domain";
import dynamic from "next/dynamic";
import { useCallback, useState } from "react";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import type { CommentType } from "../../../Share";
import { RecordActionButtons } from "../../media-comment/record-actions";
import {
	useCoarseTime,
	useOptionalPlayback,
} from "../../playback/PlaybackContext";
import type { RecordIntentKind } from "../../timeline/TimelineComposer";
import { firstName, useActivityContext } from "./activity-context";
import CommentInput from "./CommentInput";

// Same deal as the timeline: capture and upload code only loads once someone
// presses record.
const RecorderSurface = dynamic(
	() => import("../../timeline/recording/RecorderSurface"),
	{ ssr: false },
);

interface ActivityComposerProps {
	videoId: Video.VideoId;
	/** Whose video this is, for the placeholder. */
	ownerName?: string | null;
	disabled?: boolean;
	onSubmit: (content: string) => void | Promise<void>;
	setShowAuthOverlay: (show: boolean) => void;
	/** Owner is on Pro and the viewer is signed in; the upload path re-checks. */
	canRecordMedia?: boolean;
	onOptimisticComment?: (comment: CommentType) => void;
	onCommentSuccess?: (comment: CommentType) => void;
}

/**
 * The panel's composer, pinned above the comment list. Leading with it (rather
 * than parking it under the scroll) means the primary action is the first thing
 * in the sidebar and an empty panel reads as an invitation.
 */
export function ActivityComposer({
	videoId,
	ownerName,
	disabled,
	onSubmit,
	setShowAuthOverlay,
	canRecordMedia = false,
	onOptimisticComment,
	onCommentSuccess,
}: ActivityComposerProps) {
	const user = useCurrentUser();
	const { isOwner } = useActivityContext();
	const playback = useOptionalPlayback();
	const ownerFirstName = isOwner ? null : firstName(ownerName);
	const placeholder = ownerFirstName
		? `Reply to ${ownerFirstName}…`
		: "Add a comment";
	const [recordIntent, setRecordIntent] = useState<{
		kind: RecordIntentKind;
		t: number;
	} | null>(null);

	const startRecording = useCallback(
		(kind: RecordIntentKind) => {
			// Anchor to wherever the viewer is watching, same as a text comment,
			// and get out of the way of whatever they are about to record.
			const t = playback?.getCurrentTime() ?? 0;
			playback?.pause();
			setRecordIntent({ kind, t });
		},
		[playback],
	);

	// Signed out: the same shape as the real composer rather than a solid
	// sign-in bar, so the panel still opens on an invitation to write.
	if (!user) {
		return (
			<button
				type="button"
				onClick={() => setShowAuthOverlay(true)}
				className="flex gap-2 items-center p-2 w-full text-left rounded-xl border shadow-app-xs transition-colors duration-150 bg-app-surface border-app-line hover:border-app-line-strong focus-ring"
			>
				<span className="flex justify-center items-center rounded-full size-7 shrink-0 bg-app-sunken text-fg-3">
					<svg viewBox="0 0 16 16" className="size-4 fill-current" aria-hidden>
						<title>Viewer</title>
						<path d="M8 8a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm0 1.2c-2.6 0-4.8 1.5-4.8 3.3 0 .6.5 1 1.1 1h7.4c.6 0 1.1-.4 1.1-1 0-1.8-2.2-3.3-4.8-3.3Z" />
					</svg>
				</span>
				<span className="flex-1 truncate text-base sm:text-body text-fg-3">
					{placeholder}
				</span>
				<span className="inline-flex items-center px-2 h-6 font-medium rounded-md text-caption shrink-0 text-app-accent-text bg-app-accent-soft">
					Sign in
				</span>
			</button>
		);
	}

	return (
		<>
			<CommentInput
				collapsible
				onSubmit={onSubmit}
				disabled={disabled}
				placeholder={placeholder}
				buttonLabel={
					<>
						Comment
						<ComposerTime />
					</>
				}
				avatar={
					<SignedImageUrl
						image={user.imageUrl}
						name={user.name ?? "You"}
						className="size-7 rounded-full"
						letterClass="text-micro font-medium"
					/>
				}
				actions={
					canRecordMedia ? (
						<RecordActionButtons
							disabled={disabled}
							onSelect={startRecording}
						/>
					) : null
				}
			/>

			{recordIntent && (
				<RecorderSurface
					kind={recordIntent.kind}
					timestamp={recordIntent.t}
					videoId={videoId}
					onOptimisticComment={onOptimisticComment}
					onCommentSuccess={onCommentSuccess}
					onClose={() => setRecordIntent(null)}
					// The sidebar's tab pane clips overflow; an anchored card would
					// render above it, invisible (with a very live microphone).
					placement="floating"
				/>
			)}
		</>
	);
}

/** The moment a new comment will pin to. Reads as "at 0:12" to a screen reader. */
export function ComposerTime() {
	const playback = useOptionalPlayback();
	if (!playback || !(playback.getDuration() > 0)) return null;
	return <ComposerTimeLabel />;
}

function ComposerTimeLabel() {
	const time = useCoarseTime(1000);
	const label = formatComposerTime(time);
	return (
		<>
			<span
				aria-hidden
				className="px-1 font-medium tabular-nums rounded-md bg-white/15 text-micro"
			>
				{label}
			</span>
			<span className="sr-only"> at {label}</span>
		</>
	);
}

const formatComposerTime = (seconds: number) => {
	const total = Math.max(0, Math.floor(seconds));
	const hours = Math.floor(total / 3600);
	const minutes = Math.floor((total % 3600) / 60);
	const secs = String(total % 60).padStart(2, "0");
	return hours > 0
		? `${hours}:${String(minutes).padStart(2, "0")}:${secs}`
		: `${minutes}:${secs}`;
};
