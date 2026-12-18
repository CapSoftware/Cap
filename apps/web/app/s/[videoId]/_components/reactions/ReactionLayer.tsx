"use client";

import "./reaction-glass.css";
import clsx from "clsx";
import { useReducedMotion } from "motion/react";
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { usePlayback } from "../playback/PlaybackContext";
import { type ReactionBurst, subscribeReactions } from "./reaction-bus";

export interface ReplayReaction {
	id: string;
	emoji: string;
	timestamp: number;
	name: string;
	createdAt: Date;
}

interface Float extends ReactionBurst {
	key: number;
	/** Horizontal position, percent of the stage width. */
	x: number;
	/** Sent from the bar under the video: rises from the bottom edge. */
	launched: boolean;
}

const MAX_FLOATS = 8;
// A reaction posted in the last few seconds was already shown by the tap that
// made it; replaying it as the playhead crosses its timestamp would double it.
const FRESH_MS = 10_000;
// A jump bigger than this between samples is a seek, not playback.
const MAX_STEP_S = 1.5;
// Starting a pass just under the playhead lets a reaction sitting exactly at
// the start (0:00, or a chip you jumped to) rise once.
const START_EPSILON_S = 0.001;

const firstName = (name: string) => name.trim().split(/\s+/)[0] || name;

function FloatingReaction({
	float,
	reduceMotion,
	onDone,
}: {
	float: Float;
	reduceMotion: boolean;
	onDone: (key: number) => void;
}) {
	const ref = useRef<HTMLDivElement>(null);

	useLayoutEffect(() => {
		const el = ref.current;
		if (!el || typeof el.animate !== "function") {
			const timer = setTimeout(() => onDone(float.key), 1200);
			return () => clearTimeout(timer);
		}
		let animation: Animation;
		if (reduceMotion) {
			animation = el.animate(
				[
					{ opacity: 0 },
					{ opacity: 1, offset: 0.2 },
					{ opacity: 1, offset: 0.7 },
					{ opacity: 0 },
				],
				{ duration: 1400, easing: "linear" },
			);
		} else {
			const height = el.parentElement?.clientHeight ?? 320;
			const rise = Math.min(
				float.launched ? 235 : 165,
				height * 0.48,
				Math.max(0, height - el.offsetHeight - 8),
			);
			const drift = (Math.random() - 0.5) * 24;
			animation = el.animate(
				[
					{ transform: "translate(-50%, 0) scale(0.86)", opacity: 0 },
					{
						transform: `translate(-50%, ${-rise * 0.18}px) scale(1.05)`,
						opacity: 1,
						offset: 0.16,
					},
					{
						transform: `translate(calc(-50% + ${drift * 0.42}px), ${-rise * 0.62}px)`,
						opacity: 1,
						offset: 0.6,
					},
					{
						transform: `translate(calc(-50% + ${drift}px), ${-rise}px) scale(0.96)`,
						opacity: 0,
					},
				],
				{
					duration: float.launched ? 1650 : 1950,
					easing: "cubic-bezier(0.24, 0.48, 0.4, 1)",
				},
			);
		}
		animation.onfinish = () => onDone(float.key);
		return () => animation.cancel();
	}, [float.key, float.launched, reduceMotion, onDone]);

	return (
		<div
			ref={ref}
			className="flex absolute bottom-0 flex-col gap-0.5 items-center opacity-0 will-change-transform"
			style={{
				left: float.launched
					? `clamp(min(50%, 48px), ${float.x}%, max(50%, 100% - 48px))`
					: `calc(${float.x}% - max(0px, 64px - 8%))`,
				transform: "translateX(-50%)",
			}}
		>
			<span
				className={clsx(
					"reaction-bubble leading-none font-emoji",
					float.launched
						? "text-[21px] sm:text-[27px]"
						: "text-[18px] sm:text-[22px]",
				)}
			>
				{float.emoji}
			</span>
			<span className="reaction-name px-1.5 py-0.5 max-sm:py-px max-sm:text-[10px] max-w-[8rem] text-white truncate rounded-full text-micro">
				{float.name}
			</span>
		</div>
	);
}

// Replays rise in fixed lanes on the right of the stage, oldest-free first,
// so two names that cross in the same tick never land on each other.
const REPLAY_LANES = [64, 71, 78, 85, 92] as const;
const LANE_HOLD_MS = 700;
const REPLAY_STAGGER_MS = 140;
const REPLAYS_PER_SECOND = 4;

type Spawn = (burst: ReactionBurst, x?: number) => void;

function ReplayDriver({
	reactions,
	spawn,
}: {
	reactions: readonly ReplayReaction[];
	spawn: Spawn;
}) {
	const store = usePlayback();
	const reactionsRef = useRef(reactions);
	reactionsRef.current = reactions;

	useEffect(() => {
		let last = store.getCurrentTime();
		let timer: ReturnType<typeof setInterval> | null = null;
		const pending = new Set<ReturnType<typeof setTimeout>>();
		const laneFreeAt = REPLAY_LANES.map(() => 0);
		// Start times of replays shown or queued, for the per-second cap.
		const recent: number[] = [];
		let nextAt = 0;
		let overflow = 0;
		let overflowEmoji = "";
		let lastOverflowAt = Number.NEGATIVE_INFINITY;

		const launch = (burst: ReactionBurst, at: number) => {
			let lane = 0;
			for (let i = 1; i < laneFreeAt.length; i++) {
				if ((laneFreeAt[i] ?? 0) < (laneFreeAt[lane] ?? 0)) lane = i;
			}
			laneFreeAt[lane] = at + LANE_HOLD_MS;
			const x = REPLAY_LANES[lane];
			const delay = at - Date.now();
			if (delay <= 0) {
				spawn(burst, x);
				return;
			}
			const handle = setTimeout(() => {
				pending.delete(handle);
				spawn(burst, x);
			}, delay);
			pending.add(handle);
		};

		const replay = (due: ReplayReaction[]) => {
			const now = Date.now();
			while (recent.length > 0 && (recent[0] ?? now) <= now - 1000)
				recent.shift();
			let at = Math.max(now, nextAt);
			for (const reaction of due) {
				if (recent.length >= REPLAYS_PER_SECOND) {
					overflow += 1;
					overflowEmoji ||= reaction.emoji;
					continue;
				}
				recent.push(at);
				launch({ emoji: reaction.emoji, name: firstName(reaction.name) }, at);
				at += REPLAY_STAGGER_MS;
			}
			// Everything over the cap folds into one "+N" float, at most once a
			// second, so a pile-up still reads as a crowd without flooding.
			if (overflow > 0 && at - lastOverflowAt >= 1000) {
				launch({ emoji: overflowEmoji, name: `+${overflow}` }, at);
				lastOverflowAt = at;
				at += REPLAY_STAGGER_MS;
				overflow = 0;
				overflowEmoji = "";
			}
			nextAt = at;
		};

		const tick = () => {
			const now = store.getCurrentTime();
			const step = now - last;
			if (step > 0 && step < MAX_STEP_S) {
				const fresh = Date.now() - FRESH_MS;
				const due: ReplayReaction[] = [];
				for (const reaction of reactionsRef.current) {
					if (
						reaction.timestamp > last &&
						reaction.timestamp <= now &&
						reaction.createdAt.getTime() < fresh
					) {
						due.push(reaction);
					}
				}
				if (due.length > 0 || overflow > 0) replay(due);
			}
			last = now;
		};

		const sync = () => {
			if (store.getPlaying()) {
				if (timer === null) {
					last = store.getCurrentTime() - START_EPSILON_S;
					timer = setInterval(tick, 250);
				}
			} else if (timer !== null) {
				clearInterval(timer);
				timer = null;
				overflow = 0;
				overflowEmoji = "";
			}
		};

		const unsubscribe = store.subscribePlaying(sync);
		sync();
		return () => {
			unsubscribe();
			if (timer !== null) clearInterval(timer);
			for (const handle of pending) clearTimeout(handle);
			pending.clear();
		};
	}, [store, spawn]);

	return null;
}

export const ReactionLayer = memo(function ReactionLayer({
	reactions,
	replay = true,
}: {
	reactions: readonly ReplayReaction[];
	/**
	 * Off where there is no playhead (screenshots): the layer then only shows
	 * taps from the bar, and needs no PlaybackProvider above it.
	 */
	replay?: boolean;
}) {
	const reduceMotion = useReducedMotion() ?? false;
	const [floats, setFloats] = useState<Float[]>([]);
	const counter = useRef(0);

	const remove = useRef((key: number) => {
		setFloats((current) => current.filter((float) => float.key !== key));
	}).current;

	const layerRef = useRef<HTMLDivElement>(null);
	const spawn = useRef<Spawn>((burst, laneX) => {
		counter.current += 1;
		const origin = burst.originX;
		const box =
			origin === undefined ? null : layerRef.current?.getBoundingClientRect();
		const launchX =
			origin !== undefined && box && box.width > 0
				? Math.min(94, Math.max(6, ((origin - box.left) / box.width) * 100))
				: null;
		const float: Float = {
			...burst,
			key: counter.current,
			launched: launchX !== null,
			x:
				launchX ??
				laneX ??
				REPLAY_LANES[counter.current % REPLAY_LANES.length] ??
				REPLAY_LANES[0],
		};
		setFloats((current) => [...current.slice(-(MAX_FLOATS - 1)), float]);
	}).current;

	useEffect(() => subscribeReactions(spawn), [spawn]);

	return (
		<div
			ref={layerRef}
			aria-hidden
			className={clsx(
				"overflow-hidden absolute inset-x-0 top-0 rounded-[inherit] pointer-events-none z-[45]",
				replay ? "bottom-[min(76px,48%)]" : "bottom-2",
			)}
		>
			{replay && <ReplayDriver reactions={reactions} spawn={spawn} />}
			{floats.map((float) => (
				<FloatingReaction
					key={float.key}
					float={float}
					reduceMotion={reduceMotion}
					onDone={remove}
				/>
			))}
		</div>
	);
});
