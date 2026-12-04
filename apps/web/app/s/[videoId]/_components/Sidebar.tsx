import type { comments as commentsSchema } from "@cap/database/schema";
import { classNames } from "@cap/utils";
import type { ImageUpload, Video } from "@cap/web-domain";
import clsx from "clsx";
import { AnimatePresence, motion } from "motion/react";
import dynamic from "next/dynamic";
import { forwardRef, Suspense, useCallback, useMemo, useState } from "react";
import type { OrganizationSettings } from "@/app/(org)/dashboard/dashboard-data";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import type { VideoData } from "../types";
import { mergeVisibleComments, ResolveComments } from "./resolve-comments";
import { Activity } from "./tabs/Activity";
import type { SummaryEditingState } from "./tabs/SummaryEditor";

// Activity is the default tab, so it stays in the entry chunk; the other tabs
// (and their deps — react-markdown for Summary, the 1000-line transcript view)
// load when first shown. With SSR on, a non-default initial tab still renders
// server-side and preloads its own chunk. Hovering a tab button warms its
// chunk so the click still feels instant.
const importSummary = () => import("./tabs/Summary");
const importTranscript = () => import("./tabs/Transcript");
const Summary = dynamic(() => importSummary().then((m) => m.Summary));
const Transcript = dynamic(() => importTranscript().then((m) => m.Transcript));
const Settings = dynamic(() =>
	import("./tabs/Settings").then((m) => m.Settings),
);

const prefetchTab = (tabId: string) => {
	if (tabId === "summary") void importSummary();
	else if (tabId === "transcript") void importTranscript();
};

type TabType = "activity" | "transcript" | "summary" | "settings";

type CommentType = typeof commentsSchema.$inferSelect & {
	authorName?: string | null;
	authorImage?: ImageUpload.ImageUrl | null;
};

type AiGenerationStatus =
	| "QUEUED"
	| "PROCESSING"
	| "COMPLETE"
	| "ERROR"
	| "SKIPPED";

interface SidebarProps {
	sidebarId?: string;
	data: VideoData;
	comments: MaybePromise<CommentType[]>;
	addedComments: CommentType[];
	optimisticAddedComments: CommentType[];
	deletedCommentIds: CommentType["id"][];
	onCommentsChange: (
		initialComments: CommentType[],
		update: React.SetStateAction<CommentType[]>,
	) => void;
	handleCommentSuccess: (comment: CommentType) => void;
	setOptimisticComments: (newComment: CommentType) => void;
	views: MaybePromise<number>;
	onSeek?: (time: number) => void;
	videoSettings?: OrganizationSettings | null;
	videoId: Video.VideoId;
	aiData?: {
		title?: string | null;
		summary?: string | null;
		chapters?: { title: string; start: number }[] | null;
		aiGenerationStatus?: AiGenerationStatus | null;
	} | null;
	aiGenerationEnabled?: boolean;
	isScreenshot?: boolean;
	/** The owner just stopped this recording and landed here from the desktop
	 * app — surface the transcript, which is the thing appearing live. */
	recordingStopped?: boolean;
	/** Owner is on Pro and the viewer is signed in; the composer's record
	 * buttons ride on the same gate the timeline's do. */
	canRecordMedia?: boolean;
	/** Supplied on desktop, where the rail can be folded away. */
	onCollapse?: () => void;
}

const TabContent = motion.div;

const tabVariants = {
	enter: (direction: number) => ({
		x: direction > 0 ? 1000 : -1000,
		opacity: 0,
	}),
	center: {
		zIndex: 1,
		x: 0,
		opacity: 1,
	},
	exit: (direction: number) => ({
		zIndex: 0,
		x: direction < 0 ? 1000 : -1000,
		opacity: 0,
	}),
};

const tabTransition = {
	x: { type: "spring", stiffness: 300, damping: 30 },
	opacity: { duration: 0.2 },
} as const;

type ActivityCommentsProps = Omit<
	React.ComponentProps<typeof Activity>,
	"comments" | "optimisticComments" | "setComments"
> & {
	initialComments: CommentType[];
	addedComments: CommentType[];
	optimisticAddedComments: CommentType[];
	deletedCommentIds: CommentType["id"][];
	onCommentsChange: (
		initialComments: CommentType[],
		update: React.SetStateAction<CommentType[]>,
	) => void;
};

const ActivityComments = forwardRef<
	{ scrollToBottom: () => void },
	ActivityCommentsProps
>((props, ref) => {
	const {
		initialComments,
		addedComments,
		optimisticAddedComments,
		deletedCommentIds,
		onCommentsChange,
		...activityProps
	} = props;
	const settledComments = useMemo(
		() =>
			mergeVisibleComments(initialComments, addedComments, deletedCommentIds),
		[initialComments, addedComments, deletedCommentIds],
	);
	const optimisticComments = useMemo(
		() =>
			mergeVisibleComments(
				initialComments,
				optimisticAddedComments,
				deletedCommentIds,
			),
		[initialComments, optimisticAddedComments, deletedCommentIds],
	);
	// The parent applies the update to its latest state, so overlapping
	// deletes never work from a stale list.
	const setComments = useCallback<
		React.Dispatch<React.SetStateAction<CommentType[]>>
	>(
		(update) => onCommentsChange(initialComments, update),
		[initialComments, onCommentsChange],
	);

	return (
		<Activity
			ref={ref}
			{...activityProps}
			comments={settledComments}
			optimisticComments={optimisticComments}
			setComments={setComments}
		/>
	);
});

export const Sidebar = forwardRef<{ scrollToBottom: () => void }, SidebarProps>(
	(
		{
			sidebarId,
			data,
			comments,
			addedComments,
			optimisticAddedComments,
			deletedCommentIds,
			onCommentsChange,
			handleCommentSuccess,
			setOptimisticComments,
			views,
			videoSettings,
			onSeek,
			aiData,
			aiGenerationEnabled = false,
			isScreenshot = false,
			recordingStopped = false,
			canRecordMedia = false,
			onCollapse,
		},
		ref,
	) => {
		const user = useCurrentUser();

		const isOwner = Boolean(user?.id === data.owner.id);
		const isOwnerOrMember = Boolean(
			isOwner || (user && data.organizationMembers?.includes(user.id)),
		);

		const transcriptDisabled =
			videoSettings?.disableTranscript ?? data.orgSettings?.disableTranscript;

		const defaultTab =
			// Landing right after stopping a recording: the transcript is what's
			// appearing within seconds — show it instead of empty comments.
			recordingStopped && !isScreenshot && !transcriptDisabled
				? "transcript"
				: isScreenshot ||
						!(
							videoSettings?.disableComments ??
							data.orgSettings?.disableComments
						)
					? "activity"
					: !(videoSettings?.disableSummary ?? data.orgSettings?.disableSummary)
						? "summary"
						: !transcriptDisabled
							? "transcript"
							: "activity";

		const [summaryEditingState, setSummaryEditingState] =
			useState<SummaryEditingState>("clean");
		const canLeaveSummary = () =>
			summaryEditingState !== "saving" &&
			(summaryEditingState !== "dirty" ||
				window.confirm("Discard your unsaved summary and chapter changes?"));

		const [activeTab, setActiveTab] = useState<TabType>(defaultTab);
		const [[page, direction], setPage] = useState([0, 0]);

		const tabs = [
			{
				id: "activity",
				label: "Comments",
				disabled:
					videoSettings?.disableComments ?? data.orgSettings?.disableComments,
			},
			...(isScreenshot
				? []
				: [
						{
							id: "summary",
							label: "Summary",
							disabled:
								videoSettings?.disableSummary ??
								data.orgSettings?.disableSummary,
						},
						{
							id: "transcript",
							label: "Transcript",
							disabled:
								videoSettings?.disableTranscript ??
								data.orgSettings?.disableTranscript,
						},
					]),
		];

		const paginate = (tabId: TabType) => {
			if (tabId === activeTab || !canLeaveSummary()) return;
			const currentIndex = tabs.findIndex((tab) => tab.id === activeTab);
			const newIndex = tabs.findIndex((tab) => tab.id === tabId);
			const direction = newIndex > currentIndex ? 1 : -1;

			setPage([page + direction, direction]);
			setActiveTab(tabId);
		};

		const renderTabContent = () => {
			switch (activeTab) {
				case "activity":
					return (
						<Suspense
							fallback={<Activity.Skeleton isOwnerOrMember={isOwnerOrMember} />}
						>
							<ResolveComments
								comments={comments}
								render={(initialComments) => (
									<ActivityComments
										ref={ref}
										views={views}
										initialComments={initialComments}
										addedComments={addedComments}
										optimisticAddedComments={optimisticAddedComments}
										deletedCommentIds={deletedCommentIds}
										onCommentsChange={onCommentsChange}
										commentsDisabled={
											videoSettings?.disableComments ??
											data.orgSettings?.disableComments ??
											false
										}
										setOptimisticComments={setOptimisticComments}
										handleCommentSuccess={handleCommentSuccess}
										isOwnerOrMember={isOwnerOrMember}
										onSeek={onSeek}
										videoId={data.id}
										ownerName={data.owner.name}
										canRecordMedia={canRecordMedia && !isScreenshot}
									/>
								)}
							/>
						</Suspense>
					);
				case "summary":
					return (
						<Summary
							videoId={data.id}
							ownerIsPro={data.owner.isPro}
							isOwner={isOwner}
							transcriptionStatus={data.transcriptionStatus}
							duration={data.duration}
							onEditingStateChange={setSummaryEditingState}
							onSeek={onSeek}
							isSummaryDisabled={videoSettings?.disableSummary}
							areChaptersDisabled={
								videoSettings?.disableChapters ??
								data.orgSettings?.disableChapters
							}
							initialAiData={aiData || undefined}
							aiGenerationEnabled={aiGenerationEnabled}
						/>
					);
				case "transcript":
					return <Transcript data={data} onSeek={onSeek} />;
				case "settings":
					return <Settings />;
				default:
					return null;
			}
		};

		const allTabsDisabled = tabs.every((tab) => tab.disabled);

		// Desktop: a flush pane that fills its rail, so the comment list gets the
		// viewport's height rather than the video's. Phones keep the card.
		return (
			<div className="bg-white rounded-2xl border border-gray-5 overflow-hidden h-[70svh] flex flex-col lg:h-full lg:rounded-none lg:border-0">
				<div className="flex-none">
					<div
						className={clsx(
							"flex border-b border-gray-5",
							allTabsDisabled && "hidden",
						)}
					>
						{tabs
							.filter((tab) => !tab.disabled)
							.map((tab) => (
								<button
									type="button"
									key={tab.id}
									onClick={() => paginate(tab.id as TabType)}
									onPointerEnter={() => prefetchTab(tab.id)}
									onFocus={() => prefetchTab(tab.id)}
									className={classNames(
										"flex-1 px-5 py-3 text-sm font-medium relative transition-colors duration-200",
										"hover:bg-gray-1",
										activeTab === tab.id ? "bg-gray-3" : "",
									)}
								>
									<span
										className={classNames(
											"relative z-10 text-sm",
											activeTab === tab.id ? "text-gray-12" : "text-gray-9",
										)}
									>
										{tab.label}
									</span>
									{activeTab === tab.id && (
										<motion.div
											layoutId="activeTab"
											className="absolute bottom-0 left-0 right-0 h-0.5 bg-blue-500"
											initial={false}
											transition={{
												type: "spring",
												stiffness: 500,
												damping: 30,
											}}
										/>
									)}
								</button>
							))}
						{onCollapse && (
							<button
								type="button"
								onClick={() => {
									if (canLeaveSummary()) onCollapse();
								}}
								aria-label="Hide sidebar"
								title="Hide sidebar"
								aria-controls={sidebarId}
								aria-expanded={true}
								className="hidden shrink-0 items-center justify-center px-3 text-gray-9 transition-colors hover:bg-gray-1 hover:text-gray-12 lg:flex"
							>
								<svg
									viewBox="0 0 16 16"
									className="size-4 fill-current"
									aria-hidden
								>
									<title>Hide sidebar</title>
									<path d="M5.7 3.3a.6.6 0 0 0 0 .85L9.55 8 5.7 11.85a.6.6 0 1 0 .85.85l4.27-4.27a.6.6 0 0 0 0-.86L6.55 3.3a.6.6 0 0 0-.85 0Z" />
								</svg>
							</button>
						)}
					</div>
				</div>
				<div className="flex-1 min-h-0">
					<div className="overflow-hidden relative h-full">
						<AnimatePresence initial={false} custom={direction}>
							<TabContent
								key={activeTab}
								custom={direction}
								variants={tabVariants}
								initial="enter"
								animate="center"
								exit="exit"
								transition={tabTransition}
								className="overflow-auto absolute inset-0"
							>
								<div className="h-full">{renderTabContent()}</div>
							</TabContent>
						</AnimatePresence>
					</div>
				</div>
			</div>
		);
	},
);
