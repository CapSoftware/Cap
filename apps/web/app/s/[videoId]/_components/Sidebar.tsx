import type { comments as commentsSchema } from "@cap/database/schema";
import { classNames } from "@cap/utils";
import type { ImageUpload, Video } from "@cap/web-domain";
import clsx from "clsx";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import dynamic from "next/dynamic";
import {
	forwardRef,
	type KeyboardEvent,
	Suspense,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import type { OrganizationSettings } from "@/app/(org)/dashboard/dashboard-data";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import type { VideoData } from "../types";
import { Activity } from "./tabs/Activity";
import type { SummaryEditingState } from "./tabs/SummaryEditor";

// Activity is the default tab, so it stays in the entry chunk; the other tabs
// (and their deps: react-markdown for Summary, the 1000-line transcript view)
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
const DiscardSummaryDialog = dynamic(
	() => import("./DiscardSummaryDialog").then((m) => m.DiscardSummaryDialog),
	{ ssr: false },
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
	commentsData: CommentType[];
	optimisticComments: CommentType[];
	handleCommentSuccess: (comment: CommentType) => void;
	setOptimisticComments: (newComment: CommentType) => void;
	setCommentsData: React.Dispatch<React.SetStateAction<CommentType[]>>;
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
	 * app: surface the transcript, which is the thing appearing live. */
	recordingStopped?: boolean;
	/** Owner is on Pro and the viewer is signed in; the composer's record
	 * buttons ride on the same gate the timeline's do. */
	canRecordMedia?: boolean;
	/** Supplied on desktop, where the rail can be folded away. */
	onCollapse?: () => void;
}

const TabContent = motion.div;

const TAB_EASE = [0.4, 0, 0.2, 1] as const;

type PendingLeave = { kind: "tab"; tab: TabType } | { kind: "collapse" };

export const Sidebar = forwardRef<{ scrollToBottom: () => void }, SidebarProps>(
	(
		{
			sidebarId,
			data,
			commentsData,
			setCommentsData,
			optimisticComments,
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
		const reduceMotion = useReducedMotion() ?? false;
		const fallbackId = useId();
		const idBase = sidebarId ?? fallbackId;
		const panelId = `${idBase}-panel`;
		const tabId = (id: string) => `${idBase}-tab-${id}`;

		const isOwner = Boolean(user?.id === data.owner.id);
		const isOwnerOrMember = Boolean(
			isOwner || (user && data.organizationMembers?.includes(user.id)),
		);

		const commentsDisabled =
			videoSettings?.disableComments ?? data.orgSettings?.disableComments;
		const transcriptDisabled =
			videoSettings?.disableTranscript ?? data.orgSettings?.disableTranscript;
		const chaptersDisabled =
			videoSettings?.disableChapters ?? data.orgSettings?.disableChapters;

		// Viewers only see the Summary tab when there is something to read or it
		// is being written. Failed, skipped, empty and upsell states are the
		// owner's business.
		const aiStatus = aiData?.aiGenerationStatus;
		const summaryInProgress =
			aiStatus === "QUEUED" || aiStatus === "PROCESSING";
		const hasSummaryContent =
			Boolean(aiData?.summary) ||
			(!chaptersDisabled && Boolean(aiData?.chapters?.length));
		const summaryDisabled =
			Boolean(
				videoSettings?.disableSummary ?? data.orgSettings?.disableSummary,
			) ||
			(!isOwner &&
				(!data.owner.isPro || (!hasSummaryContent && !summaryInProgress)));

		const defaultTab: TabType =
			// Landing right after stopping a recording: the transcript is what's
			// appearing within seconds, so show it instead of empty comments.
			recordingStopped && !isScreenshot && !transcriptDisabled
				? "transcript"
				: isScreenshot || !commentsDisabled
					? "activity"
					: !summaryDisabled
						? "summary"
						: !transcriptDisabled
							? "transcript"
							: "activity";

		const [summaryEditingState, setSummaryEditingState] =
			useState<SummaryEditingState>("clean");
		const [pendingLeave, setPendingLeave] = useState<PendingLeave | null>(null);
		// Latched so closing the dialog still plays its exit.
		const [discardDialogMounted, setDiscardDialogMounted] = useState(false);

		const commentCount = useMemo(
			() =>
				optimisticComments.filter((comment) => comment.type !== "emoji").length,
			[optimisticComments],
		);

		const [selectedTab, setSelectedTab] = useState<TabType>(defaultTab);
		const [direction, setDirection] = useState(0);
		const tabRefs = useRef(new Map<string, HTMLButtonElement>());

		const tabs = [
			{
				id: "activity" as TabType,
				label: "Comments",
				disabled: commentsDisabled,
			},
			...(isScreenshot
				? []
				: [
						{
							id: "summary" as TabType,
							label: "Summary",
							disabled: summaryDisabled,
						},
						{
							id: "transcript" as TabType,
							label: "Transcript",
							disabled: transcriptDisabled,
						},
					]),
		];
		const visibleTabs = tabs.filter((tab) => !tab.disabled);

		// A tab can disappear under the viewer (the summary fails while they
		// watch), so fall back to the first one still shown.
		const activeTab: TabType =
			visibleTabs.length === 0 ||
			visibleTabs.some((tab) => tab.id === selectedTab)
				? selectedTab
				: (visibleTabs[0]?.id ?? selectedTab);

		const switchTab = (next: TabType) => {
			const currentIndex = tabs.findIndex((tab) => tab.id === activeTab);
			const newIndex = tabs.findIndex((tab) => tab.id === next);
			setDirection(newIndex > currentIndex ? 1 : -1);
			setSelectedTab(next);
		};

		const requestLeave = (action: PendingLeave) => {
			if (summaryEditingState === "saving") return false;
			if (summaryEditingState === "dirty") {
				setDiscardDialogMounted(true);
				setPendingLeave(action);
				return false;
			}
			return true;
		};

		const paginate = (next: TabType) => {
			if (next === activeTab || pendingLeave) return;
			if (!requestLeave({ kind: "tab", tab: next })) return;
			switchTab(next);
		};

		const collapse = () => {
			if (!onCollapse || pendingLeave) return;
			if (requestLeave({ kind: "collapse" })) onCollapse();
		};

		const discardAndLeave = () => {
			const action = pendingLeave;
			setPendingLeave(null);
			if (!action) return;
			if (action.kind === "tab") switchTab(action.tab);
			else onCollapse?.();
		};

		const handleTabKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
			const ids = visibleTabs.map((tab) => tab.id);
			if (ids.length < 2) return;
			const focused = (event.target as HTMLElement).dataset.tabId as
				| TabType
				| undefined;
			const index = ids.indexOf(focused ?? activeTab);
			let nextIndex: number;
			switch (event.key) {
				case "ArrowRight":
					nextIndex = (index + 1) % ids.length;
					break;
				case "ArrowLeft":
					nextIndex = (index - 1 + ids.length) % ids.length;
					break;
				case "Home":
					nextIndex = 0;
					break;
				case "End":
					nextIndex = ids.length - 1;
					break;
				default:
					return;
			}
			// The player seeks on arrow keys at the window level.
			event.preventDefault();
			event.stopPropagation();
			const next = ids[nextIndex];
			if (!next) return;
			tabRefs.current.get(next)?.focus();
			paginate(next);
		};

		const renderTabContent = () => {
			switch (activeTab) {
				case "activity":
					return (
						<Suspense
							fallback={<Activity.Skeleton isOwnerOrMember={isOwnerOrMember} />}
						>
							<Activity
								ref={ref}
								views={views}
								comments={commentsData}
								commentsDisabled={commentsDisabled ?? false}
								setComments={setCommentsData}
								optimisticComments={optimisticComments}
								setOptimisticComments={setOptimisticComments}
								handleCommentSuccess={handleCommentSuccess}
								isOwnerOrMember={isOwnerOrMember}
								onSeek={onSeek}
								videoId={data.id}
								ownerName={data.owner.name}
								canRecordMedia={canRecordMedia && !isScreenshot}
								isOwner={isOwner}
								isScreenshot={isScreenshot}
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
							areChaptersDisabled={chaptersDisabled}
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

		const allTabsDisabled = visibleTabs.length === 0;
		const showTablist = visibleTabs.length > 1;
		const singleTab = visibleTabs.length === 1 ? visibleTabs[0] : undefined;

		const countPill = (
			<span className="px-1.5 rounded-full tabular-nums text-micro bg-app-sunken text-fg-2">
				{commentCount}
			</span>
		);

		const collapseButton = onCollapse ? (
			<button
				type="button"
				onClick={collapse}
				aria-label="Hide sidebar"
				title="Hide sidebar"
				aria-controls={sidebarId}
				aria-expanded={true}
				className="hidden justify-center items-center self-center ml-auto rounded-lg transition-colors duration-150 size-8 shrink-0 text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring lg:flex"
			>
				<svg
					viewBox="0 0 16 16"
					className="size-4 fill-current"
					aria-hidden="true"
				>
					<path d="M5.7 3.3a.6.6 0 0 0 0 .85L9.55 8 5.7 11.85a.6.6 0 1 0 .85.85l4.27-4.27a.6.6 0 0 0 0-.86L6.55 3.3a.6.6 0 0 0-.85 0Z" />
				</svg>
			</button>
		) : null;

		const enterX = reduceMotion ? 0 : 8;
		const tabVariants = {
			enter: (d: number) => ({ opacity: 0, x: d * enterX }),
			center: { opacity: 1, x: 0 },
			exit: (d: number) => ({ opacity: 0, x: d * -enterX }),
		};

		// Desktop: a flush pane that fills its rail, so the comment list gets the
		// viewport's height rather than the video's. Phones keep a card that grows
		// with its content and scrolls with the page; overflow-clip rounds its
		// corners without becoming a scroller, so the composer can stay sticky.
		return (
			<div className="flex flex-col rounded-2xl border bg-app-surface border-app-line max-lg:overflow-clip lg:overflow-hidden lg:h-full lg:border-0 lg:shadow-app-md">
				<div className="flex-none">
					<div
						className={clsx(
							"flex px-4 h-12 border-b border-app-line",
							showTablist ? "items-end" : "items-center",
							allTabsDisabled && "hidden",
						)}
					>
						{showTablist ? (
							<div
								role="tablist"
								aria-label="Cap details"
								aria-orientation="horizontal"
								className="flex gap-5 h-full"
								onKeyDown={handleTabKeyDown}
							>
								{visibleTabs.map((tab) => {
									const selected = activeTab === tab.id;
									return (
										<button
											type="button"
											role="tab"
											id={tabId(tab.id)}
											aria-selected={selected}
											aria-controls={panelId}
											tabIndex={selected ? 0 : -1}
											data-tab-id={tab.id}
											key={tab.id}
											ref={(node) => {
												if (node) tabRefs.current.set(tab.id, node);
												else tabRefs.current.delete(tab.id);
											}}
											onClick={() => paginate(tab.id)}
											onPointerEnter={() => prefetchTab(tab.id)}
											onFocus={() => prefetchTab(tab.id)}
											className={classNames(
												"group/tab relative flex items-center h-full font-medium transition-colors duration-150 text-ui outline-none",
												selected ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
											)}
										>
											{/* The ring sits on the label: the full-height button
											    meets the card's clipped top edge. */}
											<span className="flex gap-1.5 items-center px-1 -mx-1 rounded-md group-focus-visible/tab:outline group-focus-visible/tab:outline-2 group-focus-visible/tab:outline-offset-2 group-focus-visible/tab:outline-app-accent">
												{tab.label}
												{tab.id === "activity" && commentCount > 0 && countPill}
											</span>
											{selected && (
												<motion.span
													layoutId="activeTab"
													aria-hidden
													className="absolute inset-x-0 -bottom-px h-0.5 rounded-full bg-fg-1"
													initial={false}
													transition={{
														type: "tween",
														ease: [0.77, 0, 0.175, 1],
														duration: reduceMotion ? 0 : 0.24,
													}}
												/>
											)}
										</button>
									);
								})}
							</div>
						) : (
							singleTab && (
								<h2 className="flex gap-2 items-center font-medium text-ui text-fg-1">
									{singleTab.label}
									{singleTab.id === "activity" && commentCount > 0 && countPill}
								</h2>
							)
						)}
						{collapseButton}
					</div>
				</div>
				<div className="lg:flex-1 lg:min-h-0">
					<div className="relative lg:h-full lg:overflow-hidden">
						{/* popLayout lifts the leaving pane out of flow, so on phones
						    (where panes are in flow) the two never stack. */}
						<AnimatePresence
							initial={false}
							custom={direction}
							mode="popLayout"
						>
							<TabContent
								key={activeTab}
								custom={direction}
								variants={tabVariants}
								initial="enter"
								animate="center"
								exit="exit"
								transition={{
									duration: reduceMotion ? 0.1 : 0.15,
									ease: TAB_EASE,
								}}
								{...(showTablist
									? {
											role: "tabpanel",
											id: panelId,
											"aria-labelledby": tabId(activeTab),
											tabIndex: -1,
										}
									: {})}
								className="outline-none lg:absolute lg:inset-0 lg:overflow-auto"
							>
								<div className="lg:h-full">{renderTabContent()}</div>
							</TabContent>
						</AnimatePresence>
					</div>
				</div>
				{discardDialogMounted && (
					<DiscardSummaryDialog
						open={pendingLeave !== null}
						onKeepEditing={() => setPendingLeave(null)}
						onDiscard={discardAndLeave}
					/>
				)}
			</div>
		);
	},
);
