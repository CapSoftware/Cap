"use client";

import type { Video } from "@cap/web-domain";
import type React from "react";
import { forwardRef, useMemo, useState } from "react";
import type { CommentType } from "../../../Share";
import { AuthOverlay } from "../../AuthOverlayLazy";
import { ActivityContext } from "./activity-context";
import { Comments } from "./Comments";

interface ActivityProps {
	requestedCommentId?: string | null;
	clearRequestedComment?: () => void;
	setComments: React.Dispatch<React.SetStateAction<CommentType[]>>;
	onSeek?: (time: number) => void;
	handleCommentSuccess: (comment: CommentType) => void;
	videoId: Video.VideoId;
	optimisticComments: CommentType[];
	setOptimisticComments: (newComment: CommentType) => void;
	/** Whose video this is, for the composer's placeholder. */
	ownerName?: string | null;
	/** Owner is on Pro and the viewer is signed in; uploads re-check server-side. */
	canRecordMedia?: boolean;
	/** The viewer owns this cap. */
	isOwner?: boolean;
	isScreenshot?: boolean;
}

export const Activity = forwardRef<
	{ scrollToBottom: () => void },
	ActivityProps
>(({ isOwner = false, isScreenshot = false, ...props }, ref) => {
	const [showAuthOverlay, setShowAuthOverlay] = useState(false);
	const context = useMemo(
		() => ({ isOwner, isScreenshot }),
		[isOwner, isScreenshot],
	);
	return (
		<ActivityContext.Provider value={context}>
			<div className="flex flex-col lg:h-full">
				<Comments
					{...props}
					ref={ref}
					setShowAuthOverlay={setShowAuthOverlay}
					commentsDisabled={false}
				/>
				<AuthOverlay
					isOpen={showAuthOverlay}
					onClose={() => setShowAuthOverlay(false)}
				/>
			</div>
		</ActivityContext.Provider>
	);
});
