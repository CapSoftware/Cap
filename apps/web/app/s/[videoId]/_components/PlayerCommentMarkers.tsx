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
const CARD_WIDTH = 280;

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

function markerLabel(cluster: MarkerCluster) {
	const at = formatTime(cluster.time);
	if (cluster.entries.length > 1) {
		const count = cluster.entries.length;
		const reactions = cluster.entries.filter(
			(entry) => entry.type === "emoji",
		).length;
		if (reactions === count) return `${count} reactions at ${at}`;
		if (reactions > 0) return `${count} comments and reactions at ${at}`;
		return `${count} comments at ${at}`;
	}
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
 * merge into one, and the row is a single tab stop: arrow keys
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

				const cardWidth = Math.min(width, CARD_WIDTH);
				const position = (cluster.percent / 100) * width;
				const cardLeft = Math.max(
					0,
					Math.min(position - cardWidth / 2, width - cardWidth),
				);

				return (
					// biome-ignore lint/a11y/noStaticElementInteractions: hover opens the preview; the marker inside is the real button.
					<div
						key={cluster.id}
						data-comment-stamp=""
						className={clsx(
							"absolute bottom-0 -translate-x-1/2 pointer-events-auto",
							open && "z-10",
						)}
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
							className="flex relative justify-center items-center rounded-full cursor-pointer size-6 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white focus-visible:ring-offset-1 focus-visible:ring-offset-black/50"
						>
							<span
								aria-hidden
								className={clsx(
									"h-1.5 rounded-full bg-white shadow-[0_1px_4px_rgba(0,0,0,0.5)] ring-1 ring-black/30 transition-[opacity,transform] duration-150 ease-snap motion-reduce:transition-none",
									count > 1 ? "w-3" : "w-1.5",
									open ? "motion-safe:scale-125" : "opacity-80",
								)}
							/>
						</button>

						{open && (
							<div
								id={cardId}
								className="absolute bottom-full z-[50] pb-2"
								style={{
									left: cardLeft - position + MARKER_SIZE / 2,
									width: cardWidth,
								}}
							>
								<div className="flex w-full flex-col gap-1.5 rounded-xl bg-black/80 px-3 py-2 text-white ring-1 ring-white/10 backdrop-blur-md">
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
														<span className="min-w-0 font-medium truncate text-caption">
															{entry.authorName || "Anonymous"}
														</span>
														<span className="ml-auto shrink-0 tabular-nums text-caption text-white/60">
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
