"use client";

import { LazyMotion } from "motion/react";
import * as motion from "motion/react-m";
import {
	type ComponentProps,
	type PropsWithChildren,
	type RefObject,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { untilLoaded } from "@/lib/until-loaded";
import { whenPlayable } from "./when-playable";

let loaded = false;

const loadEngine = () => import("./motion-features");

const loadFeatures = async () => {
	await whenPlayable();
	const { default: features } = await untilLoaded(loadEngine);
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

type EnteringDivProps = Omit<ComponentProps<typeof motion.div>, "initial"> & {
	ref?: RefObject<HTMLDivElement | null>;
	from: { opacity: number; y: number; scale?: number };
	timing: KeyframeAnimationOptions;
};

/** For what shows before the engine is here: the browser runs the entrance. */
export function EnteringDiv({ ref, from, timing, ...props }: EnteringDivProps) {
	const ownRef = useRef<HTMLDivElement>(null);
	const elementRef = ref ?? ownRef;
	const [initial] = useState(() => entering(from));

	useLayoutEffect(() => {
		if (initial !== false) return;
		elementRef.current?.animate?.(
			[
				{
					opacity: from.opacity,
					transform: `translateY(${from.y}px) scale(${from.scale ?? 1})`,
				},
				{ opacity: 1, transform: "none" },
			],
			timing,
		);
	}, [initial, elementRef, from, timing]);

	return <motion.div ref={elementRef} initial={initial} {...props} />;
}

export const PLAY_BUTTON_ENTRANCE = {
	from: { opacity: 0, y: 10 },
	timing: { duration: 200, easing: "ease-in-out" },
};
