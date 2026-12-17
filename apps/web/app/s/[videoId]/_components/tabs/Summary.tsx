"use client";

import type { Video } from "@cap/web-domain";
import { ListTree, LoaderCircle, PenLine, RotateCcw } from "lucide-react";
import dynamic from "next/dynamic";
import { useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { formatClock } from "@/lib/player-time";
import {
	useCoarseTime,
	useOptionalPlayback,
} from "../playback/PlaybackContext";
import { RailEmptyState } from "./RailEmptyState";
import { type SummaryEditingState, SummaryEditor } from "./SummaryEditor";

const UpgradeModal = dynamic(
	() => import("@/components/UpgradeModal").then((m) => m.UpgradeModal),
	{ ssr: false },
);

type AiGenerationStatus =
	| "QUEUED"
	| "PROCESSING"
	| "COMPLETE"
	| "ERROR"
	| "SKIPPED";

interface Chapter {
	title: string;
	start: number;
}

interface SummaryProps {
	videoId: Video.VideoId;
	onSeek?: (time: number) => void;
	initialAiData?: {
		title?: string | null;
		summary?: string | null;
		chapters?: Chapter[] | null;
		aiGenerationStatus?: AiGenerationStatus | null;
	};
	aiGenerationEnabled?: boolean;
	isSummaryDisabled?: boolean;
	areChaptersDisabled?: boolean;
	ownerIsPro: boolean;
	isOwner?: boolean;
	transcriptionStatus?: string | null;
	duration?: number | null;
	onEditingStateChange?: (state: SummaryEditingState) => void;
}

const sectionHeading = "font-medium text-ui text-fg-2";

type ChapterListProps = {
	chapters: Chapter[];
	onSeek: (time: number) => void;
};

/** Split out so the playhead only re-renders the chapter rows. */
function ChapterList(props: ChapterListProps) {
	return useOptionalPlayback() ? (
		<LiveChapterList {...props} />
	) : (
		<ChapterRows {...props} current={-1} />
	);
}

function LiveChapterList(props: ChapterListProps) {
	const time = useCoarseTime(250);
	let current = -1;
	props.chapters.forEach((chapter, index) => {
		if (chapter.start <= time) current = index;
	});
	return <ChapterRows {...props} current={current} />;
}

function ChapterRows({
	chapters,
	onSeek,
	current,
}: ChapterListProps & { current: number }) {
	return (
		<ol className="-mx-2 space-y-0.5">
			{chapters.map((chapter, index) => {
				const active = index === current;
				return (
					<li key={`${chapter.start}-${index}`}>
						<button
							type="button"
							aria-current={active ? "true" : undefined}
							onClick={() => onSeek(chapter.start)}
							className={`flex gap-3 items-start px-2 py-1.5 w-full text-left rounded-lg transition-colors duration-150 hover:bg-app-hover focus-visible:outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)] ${
								active ? "bg-app-hover" : ""
							}`}
						>
							<span
								className={`w-10 tabular-nums shrink-0 pt-px text-caption ${
									active ? "font-medium text-app-accent-text" : "text-fg-2"
								}`}
							>
								{formatClock(chapter.start)}
							</span>
							<span
								className={`flex-1 min-w-0 text-ui break-words ${
									active ? "text-fg-1" : "text-fg-2"
								}`}
							>
								{chapter.title}
							</span>
						</button>
					</li>
				);
			})}
		</ol>
	);
}

export const Summary: React.FC<SummaryProps> = ({
	videoId,
	onSeek,
	initialAiData,
	isSummaryDisabled = false,
	areChaptersDisabled = false,
	ownerIsPro,
	isOwner = false,
	transcriptionStatus,
	duration,
	onEditingStateChange,
}) => {
	const [isEditing, setIsEditing] = useState(false);
	const [saved, setSaved] = useState(false);
	const editButtonRef = useRef<HTMLButtonElement>(null);
	const [isRetrying, setIsRetrying] = useState(false);
	const [retryFailed, setRetryFailed] = useState(false);
	const [upgradeOpen, setUpgradeOpen] = useState(false);
	// Latched so closing the modal still plays its exit.
	const [upgradeMounted, setUpgradeMounted] = useState(false);

	const aiData = initialAiData || null;
	const aiGenerationStatus = aiData?.aiGenerationStatus;
	const chapters = areChaptersDisabled ? [] : (aiData?.chapters ?? []);

	// Keyed on the owner's plan, not the generation flag: a stale status on a
	// cap that can't generate must not spin forever.
	const isLoading =
		ownerIsPro &&
		(aiGenerationStatus === "QUEUED" || aiGenerationStatus === "PROCESSING") &&
		!aiData?.summary &&
		!aiData?.chapters?.length;

	const canRetry =
		isOwner &&
		(aiGenerationStatus === "ERROR" || aiGenerationStatus === "SKIPPED");
	const canEdit =
		isOwner &&
		transcriptionStatus !== "PROCESSING" &&
		aiGenerationStatus !== "QUEUED" &&
		aiGenerationStatus !== "PROCESSING";
	const editButton = canEdit ? (
		<AppButton
			ref={editButtonRef}
			variant="secondary"
			size="md"
			aria-label="Edit summary and chapters"
			onClick={() => {
				setSaved(false);
				setIsEditing(true);
			}}
		>
			<Icon icon={PenLine} size={14} />
			Edit
		</AppButton>
	) : null;

	const handleSeek = (time: number) => {
		onSeek?.(time);
	};

	const handleRetry = async () => {
		setIsRetrying(true);
		setRetryFailed(false);

		try {
			const response = await fetch(`/api/videos/${videoId}/retry-ai`, {
				method: "POST",
			});
			if (!response.ok) throw new Error(`retry-ai ${response.status}`);
			window.location.reload();
		} catch (error) {
			console.error("Failed to retry AI generation", error);
			setRetryFailed(true);
			setIsRetrying(false);
		}
	};

	if (!ownerIsPro) {
		if (!isOwner) {
			return (
				<RailEmptyState icon={ListTree} title="No summary for this video" />
			);
		}
		return (
			<>
				<RailEmptyState
					icon={ListTree}
					title="Summaries and chapters are on Pro"
					body="Every recording gets a summary and chapters you can jump to."
					actions={
						<AppButton
							variant="primary"
							size="md"
							onClick={() => {
								setUpgradeMounted(true);
								setUpgradeOpen(true);
							}}
						>
							Upgrade
						</AppButton>
					}
				/>
				{upgradeMounted && (
					<UpgradeModal open={upgradeOpen} onOpenChange={setUpgradeOpen} />
				)}
			</>
		);
	}

	if (isSummaryDisabled) return null;

	if (isEditing && isOwner) {
		return (
			<SummaryEditor
				videoId={videoId}
				initialContent={{
					summary: aiData?.summary || "",
					chapters: aiData?.chapters ?? [],
				}}
				duration={duration}
				onEditingStateChange={onEditingStateChange}
				onClose={(didSave) => {
					setIsEditing(false);
					// Set after the view mounts so the live region announces it.
					requestAnimationFrame(() => {
						setSaved(didSave);
						editButtonRef.current?.focus();
					});
				}}
			/>
		);
	}

	if (isLoading) {
		return (
			<RailEmptyState
				icon={LoaderCircle}
				busy
				title="Writing the summary"
				body="It shows up here in a minute."
			/>
		);
	}

	if (!aiData?.summary && chapters.length === 0) {
		const failed = isOwner && aiGenerationStatus === "ERROR";
		const skipped = isOwner && aiGenerationStatus === "SKIPPED";
		return (
			<RailEmptyState
				icon={ListTree}
				title={
					failed ? "Couldn't write a summary" : "No summary for this video"
				}
				body={
					failed
						? "Something went wrong on our side. Try again, or write one yourself."
						: skipped
							? "It's too short or has no speech."
							: isOwner
								? "Write one yourself, or add chapters."
								: undefined
				}
				actions={
					canEdit || canRetry ? (
						<>
							{editButton}
							{canRetry && (
								<AppButton
									variant="secondary"
									size="md"
									onClick={handleRetry}
									disabled={isRetrying}
								>
									<Icon
										icon={RotateCcw}
										size={14}
										className={
											isRetrying ? "motion-safe:animate-spin" : undefined
										}
									/>
									{isRetrying ? "Trying again" : "Try again"}
								</AppButton>
							)}
						</>
					) : undefined
				}
				note={
					retryFailed ? (
						<p role="alert" className="text-caption text-app-danger-text">
							Couldn't retry. Try again in a minute.
						</p>
					) : undefined
				}
			/>
		);
	}

	const hasSummary = Boolean(aiData?.summary);

	return (
		<div className="flex flex-col lg:h-full">
			<div className="flex-1 lg:overflow-y-auto">
				<div className="p-4 space-y-6">
					<output className="sr-only">{saved ? "Changes saved" : ""}</output>
					{hasSummary && (
						<section className="space-y-2">
							<div className="flex gap-2 justify-between items-center min-h-8">
								<h3 className={sectionHeading}>Summary</h3>
								{editButton}
							</div>
							<div className="max-w-none prose text-body text-fg-1 prose-p:my-2 prose-p:text-fg-1 prose-ul:my-2 prose-ol:my-2 prose-li:my-0 prose-li:text-fg-1 prose-li:marker:text-fg-3 prose-strong:text-fg-1 prose-headings:text-fg-1">
								<ReactMarkdown>{aiData?.summary ?? ""}</ReactMarkdown>
							</div>
						</section>
					)}

					{chapters.length > 0 && (
						<section className="space-y-2">
							<div className="flex gap-2 justify-between items-center min-h-8">
								<h3 className={sectionHeading}>Chapters</h3>
								{!hasSummary && editButton}
							</div>
							<ChapterList chapters={chapters} onSeek={handleSeek} />
						</section>
					)}
				</div>
			</div>
		</div>
	);
};
