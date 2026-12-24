"use client";

import { LazyMotion } from "motion/react";
import {
	type PropsWithChildren,
	type RefObject,
	useLayoutEffect,
	useMemo,
} from "react";
import { whenPlayable } from "./when-playable";

let loaded = false;

const loadFeatures = async () => {
	await whenPlayable();
	const { default: features } = await import("./motion-features");
	loaded = true;
	return features;
};

/**
 * The animation engine for the `motion/react-m` components below it. Those
 * render at once; the engine itself (about 35 KB gzipped) follows the video.
 */
export function MotionFeatures({ children }: PropsWithChildren) {
	return <LazyMotion features={loadFeatures}>{children}</LazyMotion>;
}

/**
 * `initial` for an element that mounts hidden and animates in. Until the
 * engine is here nothing would bring it into view, so it mounts in place.
 */
export function entering<T>(initial: T): T | false {
	return loaded ? initial : false;
}

export const PLAY_BUTTON_ENTRANCE = { opacity: 0, y: 10 };
export const PLAY_BUTTON_TIMING = { duration: 200, easing: "ease-in-out" };

type Entrance = { opacity: number; y: number; scale?: number };

/** `entering` for elements that show before the engine: the browser runs the same entrance. */
export function useEntrance(
	ref: RefObject<HTMLElement | null>,
	shown: boolean,
	from: Entrance,
	timing: KeyframeAnimationOptions,
): Entrance | false {
	// biome-ignore lint/correctness/useExhaustiveDependencies: decided once per appearance
	const initial = useMemo(() => entering(from), [shown]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs once per appearance
	useLayoutEffect(() => {
		if (!shown || initial !== false) return;
		const { opacity, y, scale = 1 } = from;
		ref.current?.animate?.(
			[
				{ opacity, transform: `translateY(${y}px) scale(${scale})` },
				{ opacity: 1, transform: "none" },
			],
			timing,
		);
	}, [shown, initial]);
	return initial;
}
