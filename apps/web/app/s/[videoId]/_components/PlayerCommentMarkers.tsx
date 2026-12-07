"use client";

import type { ImageUpload } from "@cap/web-domain";
import clsx from "clsx";
import {
	type KeyboardEvent,
	memo,
	useEffect,
	useId,
	useMemo,
	useRef,
	useState,
} from "react";
import { SignedImageUrl } from "@/components/SignedImageUrl";

export interface PlayerMarkerComment {
	id: string;
	timestamp: number | null;
	type: "text" | "emoji";
	content: string;
	authorName?: string | null;
	authorImage?: ImageUpload.ImageUrl | null;
}

interface MarkerCluster {
	id: string;
	time: number;
	percent: number;
	entries: PlayerMarkerComment[];
}

// A marker is 24px wide, so anything closer than that would overlap.
const MARKER_SIZE = 24;
const CARD_ROWS = 3;

function formatTime(seconds: number) {
	const total = Math.max(0, Math.floor(seconds));
	const h = Math.floor(total / 3600);
	const m = Math.floor((total % 3600) / 60);
	const s = String(total % 60).padStart(2, "0");
	return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
}

function buildClusters(
	comments: readonly PlayerMarkerComment[],
	duration: number,
	width: number,
): MarkerCluster[] {
	if (!(duration > 0) || !(width > 0)) return [];

	const timed = comments
		.map((comment) => ({ comment, time: Number(comment.timestamp) }))
		.filter(
			({ comment, time }) =>
				comment.timestamp !== null && Number.isFinite(time),
		)
		.sort((a, b) => a.time - b.time);

	const clusters: MarkerCluster[] = [];
	let startX = Number.NEGATIVE_INFINITY;
	for (const { comment, time } of timed) {
		const clamped = Math.min(Math.max(time, 0), duration);
		const x = (clamped / duration) * width;
		const current = clusters[clusters.length - 1];
		if (current && x - startX < MARKER_SIZE) {
			current.entries.push(comment);
			continue;
		}
		startX = x;
		clusters.push({
			id: comment.id,
			time: clamped,
			percent: (clamped / duration) * 100,
			entries: [comment],
		});
	}
	return clusters;
}

function mostFrequentEmoji(entries: readonly PlayerMarkerComment[]) {
	const counts = new Map<string, number>();
	let best: string | null = null;
	let bestCount = 0;
	for (const entry of entries) {
		if (entry.type !== "emoji") continue;
		const count = (counts.get(entry.content) ?? 0) + 1;
		counts.set(entry.content, count);
		if (count > bestCount) {
			best = entry.content;
			bestCount = count;
		}
	}
	return best;
}

function markerLabel(cluster: MarkerCluster) {
	const at = formatTime(cluster.time);
	if (cluster.entries.length > 1)
		return `${cluster.entries.length} comments at ${at}`;
	const [entry] = cluster.entries;
	const name = entry?.authorName || "Someone";
	return entry?.type === "emoji"
		? `${name} reacted ${entry.content} at ${at}`
		: `Comment from ${name} at ${at}`;
}

interface PlayerCommentMarkersProps {
	comments: readonly PlayerMarkerComment[];
	duration: number;
	/** Follows the control bar; markers stay up while one of them has focus. */
	visible: boolean;
	onSeek: (time: number) => void;
}

/**
 * Comment and reaction markers above the seek bar. Markers that would overlap
 * merge into one with a count, and the row is a single tab stop: arrow keys
 * move between markers so the player controls stay one Tab away.
 */
export const PlayerCommentMarkers = memo(function PlayerCommentMarkers({
	comments,
	duration,
	visible,
	onSeek,
}: PlayerCommentMarkersProps) {
	const railRef = useRef<HTMLDivElement>(null);
	const buttonRefs = useRef(new Map<string, HTMLButtonElement>());
	const [width, setWidth] = useState(0);
	const [openId, setOpenId] = useState<string | null>(null);
	const [activeId, setActiveId] = useState<string | null>(null);
	const [hasFocus, setHasFocus] = useState(false);
	const cardIdBase = useId();

	useEffect(() => {
		const rail = railRef.current;
		if (!rail || typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(([entry]) => {
			if (entry) setWidth(Math.round(entry.contentRect.width));
		});
		observer.observe(rail);
		return () => observer.disconnect();
	}, []);

	const clusters = useMemo(
		() => buildClusters(comments, duration, width),
		[comments, duration, width],
	);

	const activeIndex = Math.max(
		0,
		clusters.findIndex((cluster) => cluster.id === activeId),
	);

	const focusCluster = (index: number) => {
		const cluster = clusters[index];
		if (!cluster) return;
		setActiveId(cluster.id);
		buttonRefs.current.get(cluster.id)?.focus();
	};

	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		const last = clusters.length - 1;
		let next: number | null = null;
		switch (event.key) {
			case "ArrowRight":
				next = Math.min(activeIndex + 1, last);
				break;
			case "ArrowLeft":
				next = Math.max(activeIndex - 1, 0);
				break;
			case "Home":
				next = 0;
				break;
			case "End":
				next = last;
				break;
			case "Escape":
				if (openId) {
					event.stopPropagation();
					setOpenId(null);
				}
				return;
			case "Enter":
			case " ":
				// The button's own activation seeks; the player's play/pause
				// shortcut must not fire as well.
				event.stopPropagation();
				return;
			default:
				return;
		}
		event.preventDefault();
		event.stopPropagation();
		focusCluster(next);
	};

	const shown = visible || hasFocus;

	return (
		<div
			ref={railRef}
			role="toolbar"
			aria-label="Comments on the timeline"
			aria-orientation="horizontal"
			onKeyDown={onKeyDown}
			onFocus={() => setHasFocus(true)}
			onBlur={(event) => {
				if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
					setHasFocus(false);
					setOpenId(null);
				}
			}}
			className={clsx(
				"absolute inset-x-5 bottom-[65px] z-50 h-6 pointer-events-none transition-[opacity,visibility] duration-150 ease-snap max-sm:hidden motion-reduce:transition-none",
				shown ? "visible opacity-100" : "invisible opacity-0",
			)}
		>
			{clusters.map((cluster, index) => {
				const open = openId === cluster.id;
				const cardId = `${cardIdBase}-${index}`;
				const count = cluster.entries.length;
				const emoji = mostFrequentEmoji(cluster.entries);
				const face = cluster.entries.find((entry) => entry.type === "text");
				const lead = cluster.entries[0];
				const align =
					cluster.percent < 15
						? "left-0"
						: cluster.percent > 85
							? "right-0"
							: "left-1/2 -translate-x-1/2";

				return (
					// biome-ignore lint/a11y/noStaticElementInteractions: hover opens the preview; the marker inside is the real button.
					<div
						key={cluster.id}
						data-comment-stamp=""
						className="absolute bottom-0 -translate-x-1/2 pointer-events-auto"
						style={{ left: `${cluster.percent}%` }}
						onMouseEnter={() => setOpenId(cluster.id)}
						onMouseLeave={() => setOpenId(null)}
					>
						<button
							ref={(node) => {
								if (node) buttonRefs.current.set(cluster.id, node);
								else buttonRefs.current.delete(cluster.id);
							}}
							type="button"
							tabIndex={index === activeIndex ? 0 : -1}
							aria-label={markerLabel(cluster)}
							aria-describedby={open ? cardId : undefined}
							onFocus={() => {
								setActiveId(cluster.id);
								setOpenId(cluster.id);
							}}
							onClick={() => onSeek(cluster.time)}
							className="flex relative justify-center items-center rounded-full transition-transform duration-150 cursor-pointer size-6 ease-snap hover:-translate-y-0.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white focus-visible:ring-offset-1 focus-visible:ring-offset-black/50 motion-reduce:transform-none"
						>
							{emoji ? (
								<span className="text-base leading-none font-emoji drop-shadow-[0_2px_4px_rgba(0,0,0,0.55)]">
									{emoji}
								</span>
							) : (
								<SignedImageUrl
									image={(face ?? lead)?.authorImage}
									name={(face ?? lead)?.authorName || "Someone"}
									className="size-5 ring-2 ring-white shadow-[0_2px_6px_rgba(0,0,0,0.45)]"
									letterClass="text-[10px]"
								/>
							)}
							{count > 1 && (
								<span
									aria-hidden
									className="absolute -top-1 -right-2 h-4 min-w-[16px] rounded-full bg-black/70 px-1 text-center text-micro font-semibold leading-4 tabular-nums text-white ring-1 ring-white/15"
								>
									+{count - 1}
								</span>
							)}
						</button>

						{open && (
							<div
								id={cardId}
								className={clsx("absolute bottom-full z-[50] pb-2", align)}
							>
								<div className="flex w-max min-w-[200px] max-w-[280px] flex-col gap-1.5 rounded-xl bg-black/80 px-3 py-2 text-white ring-1 ring-white/10 backdrop-blur-md">
									{cluster.entries.slice(0, CARD_ROWS).map((entry) => {
										const time = Number(entry.timestamp);
										return (
											<button
												key={entry.id}
												type="button"
												tabIndex={-1}
												onClick={() => onSeek(time)}
												className="flex gap-2 items-start -mx-1 px-1 py-0.5 text-left rounded-md transition-colors duration-150 hover:bg-white/10"
											>
												<SignedImageUrl
													image={entry.authorImage}
													name={entry.authorName || "Someone"}
													className="mt-0.5 size-4 shrink-0"
													letterClass="text-[9px]"
												/>
												<span className="flex-1 min-w-0">
													<span className="flex gap-2 items-baseline">
														<span className="font-medium truncate text-caption">
															{entry.authorName || "Anonymous"}
														</span>
														<span className="ml-auto tabular-nums text-caption text-white/60">
															{formatTime(time)}
														</span>
													</span>
													<span
														className={clsx(
															"block",
															entry.type === "emoji"
																? "text-base leading-5 font-emoji"
																: clsx(
																		"text-caption text-white/75",
																		count > 1 ? "line-clamp-1" : "line-clamp-2",
																	),
														)}
													>
														{entry.content}
													</span>
												</span>
											</button>
										);
									})}
									{count > CARD_ROWS && (
										<p className="text-caption text-white/60">
											and {count - CARD_ROWS} more
										</p>
									)}
								</div>
							</div>
						)}
					</div>
				);
			})}
		</div>
	);
});
