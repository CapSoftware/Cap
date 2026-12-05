"use client";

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
		} else if (float.launched) {
			const height = el.parentElement?.clientHeight ?? 320;
			const rise = Math.min(440, height * 0.72);
			const drift = (Math.random() - 0.5) * 70;
			const tilt = (Math.random() - 0.5) * 30;
			animation = el.animate(
				[
					{ transform: "translate(-50%, 56px) scale(0.5)", opacity: 0 },
					{
						transform: `translate(calc(-50% + ${drift * 0.2}px), ${-rise * 0.28}px) scale(1.3) rotate(${tilt}deg)`,
						opacity: 1,
						offset: 0.16,
					},
					{
						transform: `translate(calc(-50% - ${drift * 0.4}px), ${-rise * 0.62}px) scale(1.05) rotate(${-tilt * 0.4}deg)`,
						opacity: 1,
						offset: 0.55,
					},
					{
						transform: `translate(calc(-50% + ${drift}px), ${-rise}px) scale(0.85)`,
						opacity: 0,
					},
				],
				{ duration: 2400, easing: "cubic-bezier(0.2, 0.9, 0.3, 1)" },
			);
		} else {
			const height = el.parentElement?.clientHeight ?? 320;
			const rise = Math.min(280, height * 0.5);
			const drift = (Math.random() - 0.5) * 48;
			const tilt = (Math.random() - 0.5) * 24;
			animation = el.animate(
				[
					{ transform: "translate(-50%, 0) scale(0.3)", opacity: 0 },
					{
						transform: `translate(calc(-50% + ${drift * 0.3}px), ${-rise * 0.14}px) scale(1.18) rotate(${tilt}deg)`,
						opacity: 1,
						offset: 0.14,
					},
					{
						transform: `translate(calc(-50% - ${drift * 0.4}px), ${-rise * 0.55}px) scale(1) rotate(${-tilt * 0.5}deg)`,
						opacity: 1,
						offset: 0.6,
					},
					{
						transform: `translate(calc(-50% + ${drift}px), ${-rise}px) scale(0.85) rotate(${tilt * 0.3}deg)`,
						opacity: 0,
					},
				],
				{ duration: 2600, easing: "cubic-bezier(0.22, 1, 0.36, 1)" },
			);
		}
		animation.onfinish = () => onDone(float.key);
		return () => animation.cancel();
	}, [float.key, float.launched, reduceMotion, onDone]);

	return (
		<div
			ref={ref}
			className={clsx(
				"flex absolute flex-col gap-1 items-center opacity-0 will-change-transform",
				float.launched ? "bottom-0" : "bottom-[22%]",
			)}
			style={{ left: `${float.x}%` }}
		>
			<span
				className={clsx(
					"leading-none font-emoji drop-shadow-[0_6px_14px_rgba(0,0,0,0.35)]",
					float.launched
						? "text-[40px] sm:text-[56px]"
						: "text-[32px] sm:text-[44px]",
				)}
			>
				{float.emoji}
			</span>
			<span className="px-2 py-0.5 max-w-[8rem] text-white truncate rounded-full backdrop-blur-md text-micro bg-black/55">
				{float.name}
			</span>
		</div>
	);
}

export const ReactionLayer = memo(function ReactionLayer({
	reactions,
}: {
	reactions: readonly ReplayReaction[];
}) {
	const store = usePlayback();
	const reduceMotion = useReducedMotion() ?? false;
	const [floats, setFloats] = useState<Float[]>([]);
	const counter = useRef(0);
	const reactionsRef = useRef(reactions);
	reactionsRef.current = reactions;

	const remove = useRef((key: number) => {
		setFloats((current) => current.filter((float) => float.key !== key));
	}).current;

	const layerRef = useRef<HTMLDivElement>(null);
	const spawn = useRef((burst: ReactionBurst) => {
		counter.current += 1;
		const box = layerRef.current?.getBoundingClientRect();
		const origin = burst.originX;
		const launchX =
			origin !== undefined && box && box.width > 0
				? Math.min(94, Math.max(6, ((origin - box.left) / box.width) * 100))
				: null;
		const float: Float = {
			...burst,
			key: counter.current,
			launched: launchX !== null,
			x: launchX ?? 62 + Math.random() * 28,
		};
		setFloats((current) => [...current.slice(-(MAX_FLOATS - 1)), float]);
	}).current;

	useEffect(() => subscribeReactions(spawn), [spawn]);

	useEffect(() => {
		let last = store.getCurrentTime();
		let timer: ReturnType<typeof setInterval> | null = null;

		const tick = () => {
			const now = store.getCurrentTime();
			const step = now - last;
			if (step > 0 && step < MAX_STEP_S) {
				const fresh = Date.now() - FRESH_MS;
				for (const reaction of reactionsRef.current) {
					if (
						reaction.timestamp > last &&
						reaction.timestamp <= now &&
						reaction.createdAt.getTime() < fresh
					) {
						spawn({ emoji: reaction.emoji, name: firstName(reaction.name) });
					}
				}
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
			}
		};

		const unsubscribe = store.subscribePlaying(sync);
		sync();
		return () => {
			unsubscribe();
			if (timer !== null) clearInterval(timer);
		};
	}, [store, spawn]);

	return (
		<div
			ref={layerRef}
			aria-hidden
			className="overflow-hidden absolute inset-0 rounded-[inherit] pointer-events-none z-[45]"
		>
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
