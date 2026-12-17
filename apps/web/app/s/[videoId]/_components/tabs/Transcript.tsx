"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "@cap/ui";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useLiveTranscript } from "hooks/use-live-transcript";
import { useInvalidateTranscript, useTranscript } from "hooks/use-transcript";
import {
	Captions,
	Check,
	Copy,
	Download,
	Globe,
	LoaderCircle,
	Search,
} from "lucide-react";
import {
	memo,
	type ReactNode,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { editTranscriptEntry } from "@/actions/videos/edit-transcript";
import {
	type LanguageCode,
	SUPPORTED_LANGUAGES,
} from "@/actions/videos/translation-languages";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { formatClock } from "@/lib/player-time";
import { formatTranscriptAsParagraphs } from "@/lib/transcript-text";
import { normalizeTranscriptCueText } from "@/lib/transcript-vtt";
import type { VideoData } from "../../types";
import { type CaptionLanguage, useCaptionContext } from "../CaptionContext";
import { useOptionalPlayback } from "../playback/PlaybackContext";
import type { TranscriptEntry } from "../utils/parse-transcript-vtt";
import { parseTranscriptVTT } from "../utils/parse-transcript-vtt";
import { formatTime } from "../utils/transcript-utils";
import { RailEmptyState } from "./RailEmptyState";
import { TranscriptEditor, TranscriptRow } from "./transcript-row";

/** After the viewer scrolls the list by hand, following waits this long. */
const FOLLOW_PAUSE_MS = 3000;

const headerButtonClass =
	"inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-fg-2 transition-colors duration-150 hover:bg-app-hover hover:text-fg-1 focus-ring disabled:pointer-events-none disabled:opacity-40 data-[state=open]:bg-app-hover data-[state=open]:text-fg-1 max-sm:size-10";

// Grows with the language name once one is picked; just the globe otherwise.
const languageTriggerClass =
	"inline-flex h-8 min-w-8 max-w-[9rem] shrink-0 items-center justify-center gap-1 rounded-lg px-2 text-fg-2 transition-colors duration-150 hover:bg-app-hover hover:text-fg-1 focus-ring disabled:pointer-events-none disabled:opacity-40 data-[state=open]:bg-app-hover data-[state=open]:text-fg-1 max-sm:h-10 max-sm:min-w-10";

const menuItemClass = "text-fg-1";

const twoLineItemClass = "min-h-11 flex-col items-start justify-center gap-0";

/** Index of the last cue that has started by `time`, or -1. */
function findActiveIndex(entries: readonly TranscriptEntry[], time: number) {
	let lo = 0;
	let hi = entries.length - 1;
	let found = -1;
	while (lo <= hi) {
		const mid = (lo + hi) >> 1;
		const entry = entries[mid];
		if (entry && entry.startTime <= time) {
			found = mid;
			lo = mid + 1;
		} else {
			hi = mid - 1;
		}
	}
	return found;
}

/**
 * The cue under the playhead. Subscribes to the page's playback store directly
 * and only sets state when the cue changes, so the list re-renders about once
 * per cue rather than on every frame. Null outside a player.
 */
function useActiveEntryId(entries: readonly TranscriptEntry[]) {
	const playback = useOptionalPlayback();
	const [activeId, setActiveId] = useState<number | null>(null);

	useEffect(() => {
		if (!playback || entries.length === 0) {
			setActiveId(null);
			return;
		}
		let current: number | null | undefined;
		return playback.subscribe((time) => {
			const index = findActiveIndex(entries, time);
			const next = index >= 0 ? (entries[index]?.id ?? null) : null;
			if (next === current) return;
			current = next;
			setActiveId(next);
		});
	}, [playback, entries]);

	return activeId;
}

const escapeRegExp = (value: string) =>
	value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

function highlight(text: string, pattern: RegExp | null): ReactNode {
	if (!pattern) return text;
	return text.split(pattern).map((part, index) =>
		index % 2 === 1 ? (
			<mark
				// biome-ignore lint/suspicious/noArrayIndexKey: parts of one fixed string
				key={index}
				className="rounded-sm bg-app-accent-soft text-fg-1"
			>
				{part}
			</mark>
		) : (
			part
		),
	);
}

const SearchResultRow = memo(function SearchResultRow({
	entry,
	current,
	pattern,
	onSelect,
}: {
	entry: TranscriptEntry;
	current: boolean;
	pattern: RegExp | null;
	onSelect: (entry: TranscriptEntry) => void;
}) {
	return (
		<button
			type="button"
			aria-current={current || undefined}
			onClick={() => onSelect(entry)}
			className={`flex w-full items-baseline gap-2.5 rounded-lg px-2 py-1.5 text-left transition-colors duration-150 focus-ring ${
				current ? "bg-app-hover" : "hover:bg-app-hover"
			}`}
		>
			<span className="min-w-10 shrink-0 text-caption leading-[22px] tabular-nums text-fg-3">
				{entry.timestamp}
			</span>
			<span className="min-w-0 flex-1 text-ui leading-[22px] text-fg-1">
				{highlight(entry.text, pattern)}
			</span>
		</button>
	);
});

interface TranscriptProps {
	data: VideoData;
	onSeek?: (time: number) => void;
	user?: { id: string } | null;
}

/** Module-level so the last live transcript survives component remounts and
 * router refreshes during the live→canonical handoff. */
const lastLiveTranscript = new Map<
	string,
	{ content: string; active: boolean }
>();

export const Transcript: React.FC<TranscriptProps> = ({ data, onSeek }) => {
	const user = useCurrentUser();
	const queryClient = useQueryClient();
	const captionContext = useCaptionContext();
	const [transcriptData, setTranscriptData] = useState<TranscriptEntry[]>([]);
	const [selectedEntry, setSelectedEntry] = useState<number | null>(null);
	const [retryTriggered, setRetryTriggered] = useState(false);
	const [editingEntry, setEditingEntry] = useState<number | null>(null);
	const [isSaving, setIsSaving] = useState(false);
	const [isCopying, setIsCopying] = useState(false);
	const [copyPressed, setCopyPressed] = useState(false);
	const [copiedRowId, setCopiedRowId] = useState<number | null>(null);
	const copiedRowTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
	const [downloadPressed, setDownloadPressed] = useState(false);

	useEffect(
		() => () => {
			if (copiedRowTimer.current) clearTimeout(copiedRowTimer.current);
		},
		[],
	);
	const downloadPressedTimer = useRef<ReturnType<typeof setTimeout> | null>(
		null,
	);
	useEffect(
		() => () => {
			if (downloadPressedTimer.current)
				clearTimeout(downloadPressedTimer.current);
		},
		[],
	);
	const [query, setQuery] = useState("");
	const [matchIndex, setMatchIndex] = useState(0);
	const listRef = useRef<HTMLDivElement>(null);
	const rowsRef = useRef<HTMLDivElement>(null);
	const userScrolledAt = useRef(0);

	const selectedLanguage =
		captionContext.selectedLanguage === "off"
			? "original"
			: captionContext.selectedLanguage;
	const isTranslating = captionContext.isTranslating;

	const {
		data: transcriptContent,
		isLoading: isTranscriptLoading,
		error: transcriptError,
	} = useTranscript(data.id, data.transcriptionStatus);

	const isLiveTranscriptEnabled =
		data.source?.type === "desktopSegments" &&
		data.metadata?.liveTranscript != null &&
		// Only while the canonical transcription is unresolved; terminal states
		// (COMPLETE, ERROR, SKIPPED, NO_AUDIO) can never produce live content.
		(data.transcriptionStatus == null ||
			data.transcriptionStatus === "PROCESSING");

	const { data: liveTranscript } = useLiveTranscript(
		data.id,
		isLiveTranscriptEnabled,
	);

	// The promotion handoff deletes the live artifact moments before the
	// canonical VTT becomes fetchable; the cache bridges that gap (and any
	// refresh) so a partial transcript never blanks back to "generating".
	if (liveTranscript?.kind === "ready") {
		lastLiveTranscript.set(data.id, {
			content: liveTranscript.content,
			active: liveTranscript.state === "active",
		});
	}
	const liveTranscriptContent =
		liveTranscript?.kind === "ready"
			? liveTranscript.content
			: (lastLiveTranscript.get(data.id)?.content ?? null);
	const isLiveTranscriptActive =
		liveTranscript?.kind === "ready" && liveTranscript.state === "active";
	const liveTranscriptData = useMemo(
		() =>
			liveTranscriptContent ? parseTranscriptVTT(liveTranscriptContent) : [],
		[liveTranscriptContent],
	);

	const showLiveTranscript = liveTranscriptData.length > 0;

	const canonicalTranscriptReady =
		data.transcriptionStatus === "COMPLETE" && transcriptData.length > 0;
	useEffect(() => {
		if (canonicalTranscriptReady) {
			lastLiveTranscript.delete(data.id);
		}
	}, [canonicalTranscriptReady, data.id]);

	const invalidateTranscript = useInvalidateTranscript();

	const retryTranscriptionMutation = useMutation({
		mutationFn: async () => {
			const response = await fetch(
				`/api/videos/${data.id}/retry-transcription`,
				{
					method: "POST",
					headers: { "Content-Type": "application/json" },
				},
			);

			if (!response.ok) {
				const errorText = await response.text();
				throw new Error(`Failed to retry transcription: ${errorText}`);
			}

			return response.json();
		},
		onSuccess: () => {
			setRetryTriggered(true);
			invalidateTranscript(data.id);
			queryClient.invalidateQueries({
				queryKey: ["videoStatus", data.id],
			});
		},
	});

	useEffect(() => {
		const vttContent = captionContext.currentVttContent;
		if (vttContent) {
			const parsed = parseTranscriptVTT(vttContent);
			setTranscriptData(parsed);
		} else if (transcriptContent && selectedLanguage === "original") {
			const parsed = parseTranscriptVTT(transcriptContent);
			setTranscriptData(parsed);
		}
	}, [captionContext.currentVttContent, transcriptContent, selectedLanguage]);

	const handleLanguageChange = (language: CaptionLanguage) => {
		captionContext.setSelectedLanguage(language);
	};

	const activeId = useActiveEntryId(transcriptData);

	// A click highlights its cue straight away; once the seek lands, the
	// playhead takes the highlight back over.
	useEffect(() => {
		if (activeId !== null) setSelectedEntry(null);
	}, [activeId]);

	const trimmedQuery = query.trim();
	const searchPattern = useMemo(
		() =>
			trimmedQuery ? new RegExp(`(${escapeRegExp(trimmedQuery)})`, "gi") : null,
		[trimmedQuery],
	);
	const matches = useMemo(() => {
		if (!trimmedQuery) return [];
		const needle = trimmedQuery.toLocaleLowerCase();
		return transcriptData.filter((entry) =>
			entry.text.toLocaleLowerCase().includes(needle),
		);
	}, [transcriptData, trimmedQuery]);
	const searching = trimmedQuery.length > 0;
	const currentMatch = matches[Math.min(matchIndex, matches.length - 1)];

	// Scrolls the list itself, never the page: on phones the rail sits under
	// the video in normal flow, and scrollIntoView would drag the whole
	// document along with it.
	const scrollRowIntoList = useCallback((index: number) => {
		const list = listRef.current;
		const row = rowsRef.current?.children[index];
		if (!list || !(row instanceof HTMLElement)) return;
		const reduce = window.matchMedia?.(
			"(prefers-reduced-motion: reduce)",
		).matches;
		if (typeof list.scrollTo !== "function") return;
		list.scrollTo({
			top: Math.max(0, row.offsetTop - list.clientHeight / 3),
			behavior: reduce ? "auto" : "smooth",
		});
	}, []);

	useEffect(() => {
		if (searching || activeId === null || editingEntry !== null) return;
		if (Date.now() - userScrolledAt.current < FOLLOW_PAUSE_MS) return;
		const index = transcriptData.findIndex((entry) => entry.id === activeId);
		if (index >= 0) scrollRowIntoList(index);
	}, [activeId, searching, editingEntry, transcriptData, scrollRowIntoList]);

	useEffect(() => {
		if (!searching || matches.length === 0) return;
		scrollRowIntoList(Math.min(matchIndex, matches.length - 1));
	}, [searching, matchIndex, matches.length, scrollRowIntoList]);

	const noteUserScroll = useCallback(() => {
		userScrolledAt.current = Date.now();
	}, []);

	const stepMatch = (direction: 1 | -1) => {
		if (matches.length === 0) return;
		setMatchIndex(
			(index) => (index + direction + matches.length) % matches.length,
		);
	};

	const handleSearchKeyDown = (
		event: React.KeyboardEvent<HTMLInputElement>,
	) => {
		if (event.key === "Enter") {
			event.preventDefault();
			stepMatch(event.shiftKey ? -1 : 1);
		} else if (event.key === "Escape" && query) {
			event.preventDefault();
			setQuery("");
			setMatchIndex(0);
		}
	};

	const isTranscriptionProcessing = useMemo(() => {
		if (
			data.transcriptionStatus === "SKIPPED" ||
			data.transcriptionStatus === "NO_AUDIO"
		) {
			return false;
		}
		if (retryTriggered && data.transcriptionStatus !== "COMPLETE") {
			return true;
		}
		return (
			data.transcriptionStatus === "PROCESSING" || !data.transcriptionStatus
		);
	}, [data.transcriptionStatus, retryTriggered]);

	const isQueryLoading =
		isTranscriptLoading && data.transcriptionStatus === "COMPLETE";

	const hasTimedOut = useMemo(() => {
		const videoCreationTime = new Date(data.createdAt).getTime();
		const fiveMinutesInMs = 5 * 60 * 1000;
		const isVideoOlderThanFiveMinutes =
			Date.now() - videoCreationTime > fiveMinutesInMs;
		return (
			isVideoOlderThanFiveMinutes &&
			!data.transcriptionStatus &&
			!retryTriggered
		);
	}, [data.createdAt, data.transcriptionStatus, retryTriggered]);

	const handleTranscriptClick = useCallback(
		(entry: TranscriptEntry) => {
			if (editingEntry === entry.id) {
				return;
			}

			setSelectedEntry(entry.id);
			onSeek?.(entry.startTime);
		},
		[editingEntry, onSeek],
	);

	const handleSearchSelect = useCallback(
		(entry: TranscriptEntry) => {
			const index = matches.indexOf(entry);
			if (index >= 0) setMatchIndex(index);
			onSeek?.(entry.startTime);
		},
		[matches, onSeek],
	);

	const startEditing = useCallback((entry: TranscriptEntry) => {
		setEditingEntry(entry.id);
	}, []);

	const copyTimestampLink = useCallback((entry: TranscriptEntry) => {
		void (async () => {
			try {
				const url = new URL(window.location.href);
				url.searchParams.set(
					"t",
					String(Math.max(0, Math.floor(entry.startTime))),
				);
				url.searchParams.delete("comment");
				url.searchParams.delete("reply");
				await navigator.clipboard.writeText(url.toString());
				setCopiedRowId(entry.id);
				if (copiedRowTimer.current) clearTimeout(copiedRowTimer.current);
				copiedRowTimer.current = setTimeout(() => setCopiedRowId(null), 1600);
				toast.success("Timestamp link copied");
			} catch {
				toast.error("Couldn't copy timestamp link");
			}
		})();
	}, []);

	// The editor replaces the row, so focus would otherwise drop to the page.
	// Handed back once the row is in the DOM again and its button is enabled.
	const refocusEditRef = useRef<number | null>(null);
	useEffect(() => {
		if (editingEntry !== null || isSaving) return;
		const id = refocusEditRef.current;
		if (id === null) return;
		refocusEditRef.current = null;
		document
			.querySelector<HTMLButtonElement>(`[data-transcript-edit="${id}"]`)
			?.focus();
	}, [editingEntry, isSaving]);

	const closeEditor = () => {
		refocusEditRef.current = editingEntry;
		setEditingEntry(null);
	};

	const cancelEditing = () => {
		closeEditor();
	};

	const saveEdit = async (editText: string) => {
		const normalizedEditText = normalizeTranscriptCueText(editText);

		if (!editingEntry || !normalizedEditText) {
			return;
		}

		setIsSaving(true);
		try {
			const result = await editTranscriptEntry(
				data.id,
				editingEntry,
				normalizedEditText,
			);

			if (result.success) {
				setTranscriptData((prev) =>
					prev.map((entry) =>
						entry.id === editingEntry
							? { ...entry, text: normalizedEditText }
							: entry,
					),
				);
				closeEditor();
				invalidateTranscript(data.id);
			} else {
				console.error("[Transcript] Failed to save transcript edit:", {
					entryId: editingEntry,
					videoId: data.id,
					errorMessage: result.message,
					result,
				});
				toast.error("Couldn't save that line. Try again.");
			}
		} catch (error) {
			console.error("[Transcript] Error saving transcript edit:", {
				entryId: editingEntry,
				videoId: data.id,
				error: error instanceof Error ? error.message : error,
				stack: error instanceof Error ? error.stack : undefined,
			});
			toast.error("Couldn't save that line. Try again.");
		} finally {
			setIsSaving(false);
		}
	};

	const formatTranscriptForClipboard = (entries: TranscriptEntry[]): string => {
		return entries
			.map((entry) => `[${entry.timestamp}] ${entry.text}`)
			.join("\n\n");
	};

	const formatTranscriptAsVTT = (entries: TranscriptEntry[]): string => {
		const vttHeader = "WEBVTT\n\n";

		const vttEntries = entries.map((entry) => {
			return `${entry.id}\n${formatTime(entry.startTime)} --> ${formatTime(
				entry.endTime,
			)}\n${entry.text}\n`;
		});

		return vttHeader + vttEntries.join("\n");
	};

	const copyTranscriptText = async (content: string) => {
		if (!content) return;

		setIsCopying(true);
		try {
			await navigator.clipboard.writeText(content);
			setCopyPressed(true);
			setTimeout(() => {
				setCopyPressed(false);
			}, 2000);
			toast.success("Transcript copied");
		} catch (error) {
			console.error("Failed to copy transcript:", error);
			toast.error("Couldn't copy. Try again.");
		} finally {
			setIsCopying(false);
		}
	};

	const copyFormattedTranscript = () => {
		if (transcriptData.length === 0) return;
		void copyTranscriptText(formatTranscriptAsParagraphs(transcriptData));
	};

	const copyTimestampedTranscript = () => {
		if (transcriptData.length === 0) return;
		void copyTranscriptText(formatTranscriptForClipboard(transcriptData));
	};

	const triggerTranscriptDownload = (
		extension: string,
		content: string,
		mimeType: string,
	) => {
		const blob = new Blob([content], { type: mimeType });
		const url = URL.createObjectURL(blob);

		const langSuffix =
			selectedLanguage === "original" ? "" : `.${selectedLanguage}`;
		const link = document.createElement("a");
		link.href = url;
		link.download = `transcript-${data.id}${langSuffix}.${extension}`;
		document.body.appendChild(link);
		link.click();
		document.body.removeChild(link);

		URL.revokeObjectURL(url);
		toast.success("Transcript downloaded");

		setDownloadPressed(true);
		if (downloadPressedTimer.current)
			clearTimeout(downloadPressedTimer.current);
		downloadPressedTimer.current = setTimeout(() => {
			downloadPressedTimer.current = null;
			setDownloadPressed(false);
		}, 2000);
	};

	const downloadTranscriptFile = () => {
		if (transcriptData.length === 0) return;
		triggerTranscriptDownload(
			"vtt",
			formatTranscriptAsVTT(transcriptData),
			"text/vtt",
		);
	};

	const downloadFormattedTranscript = () => {
		if (transcriptData.length === 0) return;
		const content = formatTranscriptAsParagraphs(transcriptData);
		if (!content) return;
		triggerTranscriptDownload("txt", `${content}\n`, "text/plain");
	};

	const canEdit = user?.id === data.owner.id && selectedLanguage === "original";

	const liveTranscriptView = showLiveTranscript ? (
		<div className="flex flex-col h-full">
			<div className="flex flex-none gap-2 items-center px-4 h-11 border-b border-app-line">
				{isLiveTranscriptActive ? (
					<span className="flex relative size-2">
						<span className="inline-flex absolute w-full h-full rounded-full opacity-75 motion-safe:animate-ping bg-app-record" />
						<span className="inline-flex relative rounded-full size-2 bg-app-record" />
					</span>
				) : (
					<LoaderCircle className="size-3 motion-safe:animate-spin text-fg-3" />
				)}
				<span className="font-medium text-ui text-fg-1">
					{isLiveTranscriptActive ? "Live transcript" : "Transcript"}
				</span>
			</div>

			<div className="overflow-y-auto flex-1">
				<div className="px-3 py-3">
					{liveTranscriptData.map((entry) => {
						const clock = formatClock(entry.startTime);
						return (
							<div
								key={entry.id}
								className={`flex items-start gap-1 rounded-lg px-2 transition-colors duration-150 ${
									selectedEntry === entry.id
										? "bg-app-hover"
										: "hover:bg-app-hover"
								}`}
							>
								{/* Inset ring: the list is a scroller and clips anything outside. */}
								<button
									className="flex flex-1 gap-2.5 items-baseline py-1.5 min-w-0 text-left rounded-lg focus-visible:outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]"
									onClick={() => handleTranscriptClick(entry)}
									type="button"
									aria-label={`Play from ${clock}. ${entry.text}`}
								>
									<span className="min-w-10 shrink-0 text-caption leading-[22px] tabular-nums text-fg-2">
										{clock}
									</span>
									<span className="flex-1 min-w-0 text-ui leading-[22px] text-fg-1">
										{entry.text}
									</span>
								</button>
							</div>
						);
					})}
					{/* The rest of the recording is still transcribing (or the final
					    transcript is being swapped in), say so under the words
					    instead of ever blanking the list. */}
					<div className="flex gap-2 items-center px-2 pt-2 pb-1 text-caption text-fg-2">
						<LoaderCircle className="size-3 motion-safe:animate-spin" />
						{isLiveTranscriptActive
							? "Transcribing as the recording uploads…"
							: "Finalizing transcript…"}
					</div>
				</div>
			</div>
		</div>
	) : null;

	if (isTranscriptionProcessing && !hasTimedOut) {
		if (liveTranscriptView) {
			return liveTranscriptView;
		}

		return (
			<RailEmptyState
				icon={LoaderCircle}
				busy
				title="Transcribing audio"
				body="The transcript shows up here shortly."
			/>
		);
	}

	if (isQueryLoading) {
		// COMPLETE but the canonical VTT is still being fetched: keep showing
		// the live transcript through the swap instead of a bare spinner.
		if (liveTranscriptView) {
			return liveTranscriptView;
		}
		return (
			<RailEmptyState icon={LoaderCircle} busy title="Loading the transcript" />
		);
	}

	const retryActions = canEdit ? (
		<AppButton
			variant="secondary"
			size="md"
			onClick={() => retryTranscriptionMutation.mutate()}
			disabled={retryTranscriptionMutation.isPending}
		>
			{retryTranscriptionMutation.isPending && (
				<Icon
					icon={LoaderCircle}
					size={14}
					className="motion-safe:animate-spin"
				/>
			)}
			{retryTranscriptionMutation.isPending ? "Trying again" : "Try again"}
		</AppButton>
	) : undefined;
	const retryNote =
		canEdit && retryTranscriptionMutation.isError ? (
			<p role="alert" className="text-caption text-app-danger-text">
				Couldn't retry. Try again in a minute.
			</p>
		) : undefined;

	if (data.transcriptionStatus === "NO_AUDIO") {
		return (
			<RailEmptyState
				icon={Captions}
				title="No audio to transcribe"
				body="This video has no audio track."
				actions={retryActions}
				note={retryNote}
			/>
		);
	}

	if (data.transcriptionStatus === "SKIPPED") {
		return (
			<RailEmptyState
				icon={Captions}
				title="Transcription is off"
				body="This video wasn't transcribed."
			/>
		);
	}

	const showRetryButton =
		data.transcriptionStatus === "ERROR" ||
		hasTimedOut ||
		(data.transcriptionStatus === "COMPLETE" &&
			!transcriptData.length &&
			!isQueryLoading &&
			transcriptError);

	if (showRetryButton) {
		const failed = data.transcriptionStatus === "ERROR";
		return (
			<RailEmptyState
				icon={Captions}
				title={failed ? "Couldn't transcribe this video" : "No transcript yet"}
				body={
					canEdit
						? failed
							? "Something went wrong on our side. Try again."
							: "It's taking longer than it should. Try again."
						: undefined
				}
				actions={retryActions}
				note={retryNote}
			/>
		);
	}

	const languageName =
		selectedLanguage === "original"
			? "Original"
			: SUPPORTED_LANGUAGES[selectedLanguage];
	const noTranscript = transcriptData.length === 0;

	return (
		<div className="flex flex-col h-full">
			<div className="flex flex-none gap-1 items-center px-3 h-11 border-b border-app-line max-sm:h-12">
				<label className="flex flex-1 gap-1.5 items-center px-2 min-w-0 h-8 rounded-lg transition-shadow duration-150 bg-app-sunken text-fg-3 focus-within:shadow-[0_0_0_2px_var(--app-accent)] max-sm:h-10">
					<Icon icon={Search} size={14} className="shrink-0" />
					<input
						type="search"
						value={query}
						onChange={(event) => {
							setQuery(event.target.value);
							setMatchIndex(0);
						}}
						onKeyDown={handleSearchKeyDown}
						disabled={noTranscript}
						placeholder="Search transcript"
						aria-label="Search transcript"
						className="flex-1 p-0 min-w-0 bg-transparent border-0 outline-none text-ui text-fg-1 placeholder:text-fg-3 focus:ring-0 [&::-webkit-search-cancel-button]:hidden"
					/>
					{searching && (
						<span
							aria-live="polite"
							className="whitespace-nowrap shrink-0 text-caption tabular-nums text-fg-2"
						>
							{matches.length === 0
								? "No matches"
								: `${Math.min(matchIndex, matches.length - 1) + 1} of ${matches.length}`}
						</span>
					)}
				</label>

				<DropdownMenu modal={false}>
					<DropdownMenuTrigger asChild>
						<button
							type="button"
							disabled={isTranslating || noTranscript}
							aria-label={`Transcript language: ${languageName}`}
							title={`Transcript language: ${languageName}`}
							className={languageTriggerClass}
						>
							{isTranslating ? (
								<LoaderCircle
									aria-hidden
									className="animate-spin size-3.5 motion-reduce:animate-none"
								/>
							) : (
								<Icon icon={Globe} size={16} />
							)}
							{selectedLanguage !== "original" && (
								<span className="truncate max-w-[6.5rem] text-ui">
									{languageName}
								</span>
							)}
						</button>
					</DropdownMenuTrigger>
					<DropdownMenuContent
						align="end"
						sideOffset={6}
						className="min-w-52 max-h-72 overflow-y-auto [mask-image:linear-gradient(to_bottom,#000_calc(100%-24px),transparent)]"
					>
						<LanguageItem
							label="Original"
							selected={selectedLanguage === "original"}
							onSelect={() => handleLanguageChange("original")}
						/>
						<DropdownMenuSeparator />
						{(
							Object.entries(SUPPORTED_LANGUAGES) as [LanguageCode, string][]
						).map(([code, name]) => (
							<LanguageItem
								key={code}
								label={name}
								selected={selectedLanguage === code}
								cached={captionContext.translatedVttContent.has(code)}
								onSelect={() => handleLanguageChange(code)}
							/>
						))}
					</DropdownMenuContent>
				</DropdownMenu>

				<DropdownMenu modal={false}>
					<DropdownMenuTrigger asChild>
						<button
							type="button"
							aria-label="Copy transcript"
							title="Copy transcript"
							disabled={isCopying || noTranscript}
							className={headerButtonClass}
						>
							{isCopying ? (
								<LoaderCircle
									aria-hidden
									className="animate-spin size-3.5 motion-reduce:animate-none"
								/>
							) : copyPressed ? (
								<Icon icon={Check} size={16} className="text-fg-1" />
							) : (
								<Icon icon={Copy} size={16} />
							)}
						</button>
					</DropdownMenuTrigger>
					<DropdownMenuContent align="end" sideOffset={6} className="min-w-52">
						<DropdownMenuItem
							className={`${menuItemClass} ${twoLineItemClass}`}
							onSelect={copyFormattedTranscript}
						>
							<span className="text-ui">Formatted text</span>
							<span className="text-caption text-fg-2">Clean paragraphs</span>
						</DropdownMenuItem>
						<DropdownMenuItem
							className={`${menuItemClass} ${twoLineItemClass}`}
							onSelect={copyTimestampedTranscript}
						>
							<span className="text-ui">With timestamps</span>
							<span className="text-caption text-fg-2">
								Each line with its time
							</span>
						</DropdownMenuItem>
					</DropdownMenuContent>
				</DropdownMenu>

				<DropdownMenu modal={false}>
					<DropdownMenuTrigger asChild>
						<button
							type="button"
							aria-label="Download transcript"
							title="Download transcript"
							disabled={noTranscript}
							className={headerButtonClass}
						>
							{downloadPressed ? (
								<Icon icon={Check} size={16} className="text-fg-1" />
							) : (
								<Icon icon={Download} size={16} />
							)}
						</button>
					</DropdownMenuTrigger>
					<DropdownMenuContent align="end" sideOffset={6} className="min-w-52">
						<DropdownMenuItem
							className={`${menuItemClass} ${twoLineItemClass}`}
							onSelect={downloadFormattedTranscript}
						>
							<span className="text-ui">Text file</span>
							<span className="text-caption text-fg-2">
								Clean paragraphs for docs (.txt)
							</span>
						</DropdownMenuItem>
						<DropdownMenuItem
							className={`${menuItemClass} ${twoLineItemClass}`}
							onSelect={downloadTranscriptFile}
						>
							<span className="text-ui">Captions file</span>
							<span className="text-caption text-fg-2">
								Timestamped subtitles (.vtt)
							</span>
						</DropdownMenuItem>
					</DropdownMenuContent>
				</DropdownMenu>
			</div>

			<div
				ref={listRef}
				onWheel={noteUserScroll}
				onTouchMove={noteUserScroll}
				className="overflow-y-auto relative flex-1"
			>
				{isTranslating && (
					<div className="flex absolute inset-0 z-10 justify-center items-center backdrop-blur-[2px] bg-[color-mix(in_oklab,var(--app-surface)_80%,transparent)]">
						<div className="text-center">
							<LoaderCircle className="mx-auto size-5 motion-safe:animate-spin text-fg-3" />
							<p className="mt-3 text-caption text-fg-2">
								Translating transcript…
							</p>
						</div>
					</div>
				)}
				{searching ? (
					<div ref={rowsRef} className="px-3 py-3">
						{matches.map((entry) => (
							<SearchResultRow
								key={entry.id}
								entry={entry}
								current={entry === currentMatch}
								pattern={searchPattern}
								onSelect={handleSearchSelect}
							/>
						))}
						{matches.length === 0 && (
							<p className="px-2 py-6 text-center text-ui text-fg-2">
								Nothing matches “{trimmedQuery}”.
							</p>
						)}
					</div>
				) : (
					<div ref={rowsRef} className="px-3 py-3">
						{transcriptData.map((entry) =>
							editingEntry === entry.id ? (
								<div
									key={entry.id}
									className="flex gap-1 items-start px-2 rounded-lg transition-colors group bg-app-sunken"
								>
									<TranscriptEditor
										entry={entry}
										isSaving={isSaving}
										onSave={saveEdit}
										onCancel={cancelEditing}
									/>
								</div>
							) : (
								<TranscriptRow
									key={entry.id}
									entry={entry}
									selected={(selectedEntry ?? activeId) === entry.id}
									copied={copiedRowId === entry.id}
									canEdit={canEdit}
									isSaving={isSaving}
									onSelect={handleTranscriptClick}
									onEdit={startEditing}
									onCopyLink={copyTimestampLink}
								/>
							),
						)}
					</div>
				)}
			</div>
		</div>
	);
};

function LanguageItem({
	label,
	selected,
	cached = false,
	onSelect,
}: {
	label: string;
	selected: boolean;
	cached?: boolean;
	onSelect: () => void;
}) {
	return (
		<DropdownMenuItem
			role="menuitemradio"
			aria-checked={selected}
			onSelect={onSelect}
			className={menuItemClass}
		>
			<span className="flex-1 truncate">{label}</span>
			{cached && !selected && (
				<span className="text-caption text-fg-2">Ready</span>
			)}
			{selected && <Icon icon={Check} size={14} className="text-fg-2" />}
		</DropdownMenuItem>
	);
}
