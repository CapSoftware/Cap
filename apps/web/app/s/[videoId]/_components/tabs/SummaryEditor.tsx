"use client";

import { Button } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { useQueryClient } from "@tanstack/react-query";
import { LoaderCircle, Plus, Trash2 } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { editAiContent } from "@/actions/videos/edit-ai-content";
import type { VideoStatusResult } from "@/actions/videos/get-status";
import {
	type AiContent,
	chaptersEqual,
	formatChapterTime,
	MAX_CHAPTER_TITLE_LENGTH,
	MAX_CHAPTERS,
	MAX_SUMMARY_LENGTH,
	normalizeAiContent,
	parseChapterTime,
	validateAiContent,
} from "@/lib/ai-content";

export type SummaryEditingState = "clean" | "dirty" | "saving";

export function SummaryEditor({
	videoId,
	initialContent,
	duration,
	onClose,
	onEditingStateChange,
}: {
	videoId: Video.VideoId;
	initialContent: AiContent;
	duration?: number | null;
	onClose: (saved: boolean) => void;
	onEditingStateChange?: (state: SummaryEditingState) => void;
}) {
	const queryClient = useQueryClient();
	const id = useId();
	const [expected] = useState(initialContent);
	const [normalizedExpected] = useState(() =>
		normalizeAiContent(initialContent),
	);
	const [summary, setSummary] = useState(initialContent.summary);
	const nextId = useRef(initialContent.chapters.length);
	const [chapters, setChapters] = useState<
		{ id: number; title: string; time: string; originalStart?: number }[]
	>(() =>
		initialContent.chapters.map((chapter, index) => ({
			id: index,
			title: chapter.title,
			time: formatChapterTime(chapter.start),
			originalStart: chapter.start,
		})),
	);
	const [isSaving, setIsSaving] = useState(false);
	const savingRef = useRef(false);
	const [error, setError] = useState<string | null>(null);
	const summaryRef = useRef<HTMLTextAreaElement>(null);
	const value: AiContent = {
		summary: summary.trim(),
		chapters: chapters.map((chapter) => ({
			title: chapter.title.trim(),
			start: chapter.originalStart ?? parseChapterTime(chapter.time),
		})),
	};
	const dirty =
		value.summary !== normalizedExpected.summary ||
		!chaptersEqual(value.chapters, normalizedExpected.chapters);
	const validationError = validateAiContent(value, duration);

	useEffect(() => {
		summaryRef.current?.focus();
	}, []);

	useEffect(() => {
		onEditingStateChange?.(isSaving ? "saving" : dirty ? "dirty" : "clean");
		return () => onEditingStateChange?.("clean");
	}, [dirty, isSaving, onEditingStateChange]);

	useEffect(() => {
		if (!dirty) return;
		const handleUnload = (event: BeforeUnloadEvent) => event.preventDefault();
		window.addEventListener("beforeunload", handleUnload);
		return () => window.removeEventListener("beforeunload", handleUnload);
	}, [dirty]);

	const save = async () => {
		if (savingRef.current || validationError || !dirty) return;
		savingRef.current = true;
		setIsSaving(true);
		setError(null);
		try {
			const queryKey = ["videoStatus", videoId];
			await queryClient.cancelQueries({ queryKey });
			const result = await editAiContent(videoId, { value, expected });
			if (!result.success) {
				setError(result.message);
				void queryClient.invalidateQueries({ queryKey });
				return;
			}
			await queryClient.cancelQueries({ queryKey });
			queryClient.setQueryData<VideoStatusResult>(queryKey, (current) =>
				current ? { ...current, ...result.data } : current,
			);
			void queryClient.invalidateQueries({ queryKey });
			onClose(true);
		} catch {
			setError("Couldn't save your changes. Please try again.");
		} finally {
			savingRef.current = false;
			setIsSaving(false);
		}
	};

	return (
		<form
			className="flex flex-col h-full min-h-0"
			onSubmit={(event) => {
				event.preventDefault();
				void save();
			}}
			onKeyDown={(event) => {
				if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
					event.preventDefault();
					void save();
				}
			}}
		>
			<div className="overflow-y-auto flex-1 p-4 space-y-6">
				<div className="space-y-2">
					<label
						htmlFor={`${id}-summary`}
						className="block font-medium text-ui text-fg-1"
					>
						Summary
					</label>
					<p id={`${id}-summary-help`} className="text-caption text-fg-2">
						Edit the summary below. Markdown formatting is supported.
					</p>
					<textarea
						ref={summaryRef}
						id={`${id}-summary`}
						aria-describedby={`${id}-summary-help`}
						value={summary}
						onChange={(event) => setSummary(event.target.value)}
						maxLength={MAX_SUMMARY_LENGTH}
						disabled={isSaving}
						rows={10}
						data-cap-input=""
						data-own-size=""
						data-own-padding=""
						className="block p-3 w-full leading-relaxed resize-y min-h-40"
					/>
				</div>
				<fieldset disabled={isSaving} className="space-y-3">
					<legend className="font-medium text-ui text-fg-1">Chapters</legend>
					<p id={`${id}-time-help`} className="text-caption text-fg-2">
						Use MM:SS or HH:MM:SS. Keep timestamps in order.
					</p>
					{chapters.map((chapter, index) => (
						<div key={chapter.id} className="flex gap-2 items-start">
							<div className="w-[5.5rem] shrink-0">
								<label htmlFor={`${id}-time-${chapter.id}`} className="sr-only">
									Chapter {index + 1} timestamp
								</label>
								<input
									id={`${id}-time-${chapter.id}`}
									aria-describedby={`${id}-time-help`}
									value={chapter.time}
									onChange={(event) =>
										setChapters((current) =>
											current.map((item) =>
												item.id === chapter.id
													? {
															...item,
															time: event.target.value,
															originalStart: undefined,
														}
													: item,
											),
										)
									}
									placeholder="00:00"
									inputMode="numeric"
									data-cap-input=""
									data-own-padding=""
									className="px-2.5 w-full font-sans tabular-nums"
								/>
							</div>
							<div className="flex-1 min-w-0">
								<label
									htmlFor={`${id}-title-${chapter.id}`}
									className="sr-only"
								>
									Chapter {index + 1} title
								</label>
								<input
									id={`${id}-title-${chapter.id}`}
									value={chapter.title}
									onChange={(event) =>
										setChapters((current) =>
											current.map((item) =>
												item.id === chapter.id
													? { ...item, title: event.target.value }
													: item,
											),
										)
									}
									maxLength={MAX_CHAPTER_TITLE_LENGTH}
									placeholder="Chapter title"
									data-cap-input=""
									className="w-full"
								/>
							</div>
							<button
								type="button"
								aria-label={`Remove chapter ${index + 1}`}
								onClick={() =>
									setChapters((current) =>
										current.filter((item) => item.id !== chapter.id),
									)
								}
								className="flex justify-center items-center rounded-lg transition-colors duration-150 size-8 shrink-0 text-fg-3 hover:bg-app-hover hover:text-app-danger-text focus-ring [@media(pointer:coarse)]:size-10"
							>
								<Trash2 aria-hidden className="size-4" strokeWidth={1.5} />
							</button>
						</div>
					))}
					<Button
						type="button"
						variant="gray"
						size="sm"
						disabled={chapters.length >= MAX_CHAPTERS || isSaving}
						onClick={() => {
							const chapterId = nextId.current++;
							setChapters((current) => [
								...current,
								{
									id: chapterId,
									title: "",
									time: current.length ? "" : "00:00",
									originalStart: undefined,
								},
							]);
							requestAnimationFrame(() =>
								document.getElementById(`${id}-title-${chapterId}`)?.focus(),
							);
						}}
					>
						<Plus className="mr-1.5 size-4" /> Add chapter
					</Button>
				</fieldset>
			</div>
			<div className="p-4 space-y-3 border-t shrink-0 border-app-line bg-app-surface">
				{(error || validationError) && (
					<p role="alert" className="text-caption text-app-danger-text">
						{error || validationError}
					</p>
				)}
				<div className="flex justify-end gap-2">
					<Button
						type="button"
						variant="gray"
						size="sm"
						disabled={isSaving}
						onClick={() => onClose(false)}
					>
						Cancel
					</Button>
					<Button
						type="submit"
						variant="primary"
						size="sm"
						disabled={isSaving || !dirty || !!validationError}
					>
						{isSaving && (
							<LoaderCircle className="mr-1.5 size-4 animate-spin" />
						)}
						{isSaving ? "Saving…" : "Save changes"}
					</Button>
				</div>
			</div>
		</form>
	);
}
