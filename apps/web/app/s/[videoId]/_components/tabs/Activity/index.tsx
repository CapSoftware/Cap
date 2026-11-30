"use client";

import type { Video } from "@cap/web-domain";
import type React from "react";
import { forwardRef, type JSX, Suspense, useState } from "react";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import type { CommentType } from "../../../Share";
import { AuthOverlay } from "../../AuthOverlayLazy";
import Analytics, { AnalyticsSkeleton } from "./Analytics";
import { Comments } from "./Comments";

interface ActivityProps {
	views: MaybePromise<number>;
	comments: CommentType[];
	setComments: React.Dispatch<React.SetStateAction<CommentType[]>>;
	onSeek?: (time: number) => void;
	hideTimestamps?: boolean;
	handleCommentSuccess: (comment: CommentType) => void;
	videoId: Video.VideoId;
	optimisticComments: CommentType[];
	setOptimisticComments: (newComment: CommentType) => void;
	isOwnerOrMember: boolean;
	commentsDisabled: boolean;
	/** Whose video this is, for the composer's placeholder. */
	ownerName?: string | null;
	/** Owner is on Pro and the viewer is signed in; uploads re-check server-side. */
	canRecordMedia?: boolean;
}

export const Activity = Object.assign(
	forwardRef<{ scrollToBottom: () => void }, ActivityProps>(
		(
			{
				videoId,
				isOwnerOrMember,
				comments,
				handleCommentSuccess,
				optimisticComments,
				setOptimisticComments,
				setComments,
				commentsDisabled,
				ownerName,
				canRecordMedia,
				...props
			},
			ref,
		) => {
			return (
				<Activity.Shell
					analytics={
						<Suspense fallback={<AnalyticsSkeleton />}>
							<Analytics
								videoId={videoId}
								views={props.views}
								comments={comments}
							/>
						</Suspense>
					}
					isOwnerOrMember={isOwnerOrMember}
				>
					{({ setShowAuthOverlay }) => (
						<Comments
							ref={ref}
							handleCommentSuccess={handleCommentSuccess}
							optimisticComments={optimisticComments}
							setOptimisticComments={setOptimisticComments}
							setComments={setComments}
							videoId={videoId}
							setShowAuthOverlay={setShowAuthOverlay}
							onSeek={props.onSeek}
							hideTimestamps={props.hideTimestamps}
							commentsDisabled={commentsDisabled}
							ownerName={ownerName}
							canRecordMedia={canRecordMedia}
						/>
					)}
				</Activity.Shell>
			);
		},
	),
	{
		Shell: (props: {
			analytics?: JSX.Element;
			isOwnerOrMember: boolean;
			children?: (props: {
				setShowAuthOverlay: (show: boolean) => void;
			}) => JSX.Element;
		}) => {
			const user = useCurrentUser();
			const [showAuthOverlay, setShowAuthOverlay] = useState(false);

			return (
				<div className="flex flex-col h-full">
					{user && props.isOwnerOrMember && props.analytics}

					{props.children?.({ setShowAuthOverlay })}

					<AuthOverlay
						isOpen={showAuthOverlay}
						onClose={() => setShowAuthOverlay(false)}
					/>
				</div>
			);
		},
		Skeleton: (props: { isOwnerOrMember: boolean }) => (
			<Activity.Shell {...props} analytics={<AnalyticsSkeleton />}>
				{({ setShowAuthOverlay }) => (
					<Comments.Skeleton setShowAuthOverlay={setShowAuthOverlay} />
				)}
			</Activity.Shell>
		),
	},
);
