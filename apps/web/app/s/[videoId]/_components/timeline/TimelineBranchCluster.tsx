"use client";

import type { ImageUpload } from "@cap/web-domain";
import clsx from "clsx";
import { memo } from "react";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { BranchAnchor, NODE_BASE_CLASS } from "./TimelineBranch";
import {
	CLUSTER_BADGE_W,
	CLUSTER_FACE,
	CLUSTER_FACE_OVERLAP,
	CLUSTER_MAX_FACES,
	CLUSTER_PAD_X,
} from "./timeline-constants";

// The badge's share of CLUSTER_BADGE_W that is margin rather than pill.
const BADGE_GAP = 4;

export interface ClusterFace {
	id: string;
	name: string;
	image: ImageUpload.ImageUrl | null;
}

interface TimelineBranchClusterProps {
	id: string;
	left: string;
	stem: number;
	/** Pre-sliced by the layout pass; stable across hover renders. */
	faces: readonly ClusterFace[];
	total: number;
	timeLabel: string;
	delay: number;
	reduceMotion: boolean;
}

/**
 * A stack of comments that landed too close together to draw separately.
 * Widens with the number of faces, so it still reads as "several people" at a
 * glance without blowing past its neighbours.
 */
export const TimelineBranchCluster = memo(function TimelineBranchCluster({
	id,
	left,
	stem,
	faces,
	total,
	timeLabel,
	delay,
	reduceMotion,
}: TimelineBranchClusterProps) {
	// Two faces at most: a third, overlapped at 22px, only shows a sliver of
	// its letter and reads as a rendering glitch.
	const shown =
		faces.length > CLUSTER_MAX_FACES
			? faces.slice(0, CLUSTER_MAX_FACES)
			: faces;
	const overflow = total - shown.length;
	const label = `${total} comments at ${timeLabel}`;

	return (
		<BranchAnchor
			left={left}
			stem={stem}
			delay={delay}
			reduceMotion={reduceMotion}
		>
			<button
				type="button"
				data-comment-id={id}
				data-timeline-node=""
				aria-label={label}
				title={label}
				className={clsx(
					NODE_BASE_CLASS,
					"h-8 gap-0 rounded-full bg-app-surface ring-1 ring-app-line",
					"shadow-app-xs",
				)}
				// Sized from the same numbers the layout measures the pill with.
				style={{ top: stem, paddingInline: CLUSTER_PAD_X }}
			>
				{shown.map((face, index) => (
					<span
						key={face.id}
						className="block shrink-0 overflow-hidden rounded-full ring-2 ring-app-surface"
						style={{
							width: CLUSTER_FACE,
							height: CLUSTER_FACE,
							marginLeft: index > 0 ? -CLUSTER_FACE_OVERLAP : 0,
							zIndex: shown.length - index,
						}}
					>
						<SignedImageUrl
							image={face.image}
							name={face.name}
							className="size-full"
							letterClass="text-micro font-medium"
						/>
					</span>
				))}
				{overflow > 0 && (
					<span
						className="flex h-5 shrink-0 items-center justify-center rounded-full bg-app-sunken text-micro font-medium tabular-nums text-fg-2"
						style={{
							marginLeft: BADGE_GAP,
							width: CLUSTER_BADGE_W - BADGE_GAP,
						}}
					>
						+{overflow}
					</span>
				)}
			</button>
		</BranchAnchor>
	);
});
